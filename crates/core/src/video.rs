//! Splits encoded frames into datagrams and puts them back together over a
//! lossy network: selective resend first, a fresh keyframe as the last resort.
use crate::wire::Fragment;
use std::collections::{BTreeMap, VecDeque};

/// Keeps every packet under 1280 bytes on the wire, which also fits VPN links.
pub const PAYLOAD: usize = 1180;
const HISTORY: usize = 48;
const MAX_FRAGMENTS: usize = 16_000;

struct Sent {
    id: u32,
    key: bool,
    captured_us: u64,
    data: Vec<u8>,
}

/// Host side: numbers frames and remembers recent ones for resending.
#[derive(Default)]
pub struct Packetizer {
    next: u32,
    history: VecDeque<Sent>,
}

impl Sent {
    fn count(&self) -> usize {
        self.data.len().div_ceil(PAYLOAD)
    }
    fn fragment(&self, i: usize) -> Fragment<'_> {
        Fragment {
            frame: self.id,
            index: i as u16,
            count: self.count() as u16,
            key: self.key,
            captured_us: self.captured_us,
            data: &self.data[i * PAYLOAD..self.data.len().min((i + 1) * PAYLOAD)],
        }
    }
}

impl Packetizer {
    /// Stores a frame and returns its id, or `None` if it cannot be sent.
    pub fn push(&mut self, data: Vec<u8>, key: bool, captured_us: u64) -> Option<u32> {
        if data.is_empty() || data.len() > MAX_FRAGMENTS * PAYLOAD {
            return None;
        }
        let id = self.next;
        self.next += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Sent { id, key, captured_us, data });
        Some(id)
    }

    pub fn latest(&self) -> Option<u32> {
        self.history.back().map(|f| f.id)
    }

    pub fn fragments(&self, id: u32) -> impl Iterator<Item = Fragment<'_>> {
        self.history.iter().filter(move |f| f.id == id).flat_map(|f| (0..f.count()).map(|i| f.fragment(i)))
    }

    /// Fragments to resend for a NACK (an empty list means all of them).
    pub fn resend(&self, id: u32, missing: &[u16]) -> Vec<Fragment<'_>> {
        let Some(f) = self.history.iter().find(|f| f.id == id) else { return vec![] };
        if missing.is_empty() {
            return (0..f.count()).map(|i| f.fragment(i)).collect();
        }
        missing.iter().map(|&i| i as usize).filter(|&i| i < f.count()).map(|i| f.fragment(i)).collect()
    }
}

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub id: u32,
    pub key: bool,
    pub captured_us: u64,
    pub data: Vec<u8>,
}

struct Partial {
    count: u16,
    received: u16,
    highest: u16,
    have: Vec<bool>,
    len: usize,
    data: Vec<u8>,
    key: bool,
    captured_us: u64,
    last_us: u64,
}

impl Partial {
    fn complete(&self) -> bool {
        self.received == self.count
    }
}

#[derive(Debug, PartialEq)]
pub enum Request {
    Nack { frame: u32, missing: Vec<u16> },
    Keyframe,
}

/// Client side: emits complete frames strictly in order.
pub struct Reassembler {
    next: u32,
    newest: Option<u32>,
    waiting_key: bool,
    frames: BTreeMap<u32, Partial>,
    nacked: BTreeMap<u32, u64>,
    stuck_since: Option<u64>,
    key_requested: u64,
    pub received: u64,
    pub lost: u64,
}

impl Default for Reassembler {
    fn default() -> Self {
        Self::new()
    }
}

/// How long out-of-order packets get before they count as lost.
const REORDER_US: u64 = 1_500;
const KEY_RETRY_US: u64 = 150_000;
const MAX_AHEAD: u32 = 256;

impl Reassembler {
    pub fn new() -> Self {
        Self {
            next: 0,
            newest: None,
            waiting_key: true,
            frames: BTreeMap::new(),
            nacked: BTreeMap::new(),
            stuck_since: None,
            key_requested: 0,
            received: 0,
            lost: 0,
        }
    }

    pub fn push(&mut self, f: Fragment, now: u64) {
        let last = f.index + 1 == f.count;
        if f.frame < self.next
            || f.index >= f.count
            || f.count as usize > MAX_FRAGMENTS
            || f.data.len() > PAYLOAD
            || (!last && f.data.len() != PAYLOAD)
        {
            return;
        }
        self.received += 1;
        self.saw(f.frame);
        let p = self.frames.entry(f.frame).or_insert_with(|| Partial {
            count: f.count,
            received: 0,
            highest: 0,
            have: vec![false; f.count as usize],
            len: 0,
            data: vec![0; f.count as usize * PAYLOAD],
            key: f.key,
            captured_us: f.captured_us,
            last_us: now,
        });
        let i = f.index as usize;
        if p.count != f.count || p.have[i] {
            return;
        }
        p.have[i] = true;
        p.received += 1;
        p.highest = p.highest.max(f.index);
        p.len += f.data.len();
        p.last_us = now;
        p.data[i * PAYLOAD..i * PAYLOAD + f.data.len()].copy_from_slice(f.data);
    }

    /// The host says this frame exists, even if none of it arrived.
    pub fn saw(&mut self, frame: u32) {
        self.newest = Some(self.newest.map_or(frame, |n| n.max(frame)));
        // Fell hopelessly behind (e.g. the PC slept): start over from a keyframe.
        if !self.waiting_key && frame > self.next + MAX_AHEAD {
            self.waiting_key = true;
        }
        while self.frames.len() > MAX_AHEAD as usize {
            self.frames.pop_first();
        }
    }

    pub fn pop(&mut self, now: u64) -> Option<Frame> {
        let ready = self.frames.get(&self.next).is_some_and(|p| p.complete() && (!self.waiting_key || p.key));
        let id = if ready {
            self.next
        } else {
            // A complete keyframe lets us skip whatever is still missing.
            *self.frames.iter().find(|(_, p)| p.key && p.complete())?.0
        };
        let mut p = self.frames.remove(&id)?;
        self.next = id + 1;
        self.frames = self.frames.split_off(&self.next);
        self.nacked = self.nacked.split_off(&self.next);
        self.waiting_key = false;
        self.stuck_since = self.newest.filter(|&n| n >= self.next).map(|_| now);
        p.data.truncate(p.len);
        Some(Frame { id, key: p.key, captured_us: p.captured_us, data: p.data })
    }

    /// Call every couple of milliseconds; returns what to ask the host for.
    pub fn poll(&mut self, now: u64, rtt_us: u64) -> Vec<Request> {
        let mut out = vec![];
        let behind = self.newest.is_some_and(|n| n >= self.next);
        if behind && !self.waiting_key {
            let since = *self.stuck_since.get_or_insert(now);
            if now.saturating_sub(since) > (rtt_us * 5).clamp(80_000, 400_000) {
                self.waiting_key = true;
                self.key_requested = 0;
            }
        }
        if self.waiting_key && now.saturating_sub(self.key_requested) > KEY_RETRY_US.max(rtt_us * 2) {
            self.key_requested = now;
            out.push(Request::Keyframe);
        }
        let Some(newest) = self.newest else { return out };
        let retry = (rtt_us * 3 / 2).max(6_000);
        for id in self.next..=newest.min(self.next + 32) {
            let missing = match self.frames.get(&id) {
                Some(p) if p.complete() || (self.waiting_key && !p.key) => continue,
                None if self.waiting_key => continue,
                None => vec![],
                Some(p) => {
                    // Later packets prove a gap; silence proves a lost tail.
                    let end = if id < newest || now.saturating_sub(p.last_us) > 4_000 { p.count } else { p.highest };
                    let m: Vec<u16> = (0..end).filter(|&i| !p.have[i as usize]).take(500).collect();
                    if m.is_empty() {
                        continue;
                    }
                    m
                }
            };
            // First sighting only starts the reorder timer; later ones resend.
            match self.nacked.get(&id).copied() {
                None => {
                    self.nacked.insert(id, now + REORDER_US);
                }
                Some(due) if now >= due => {
                    self.nacked.insert(id, now + retry);
                    self.lost += missing.len().max(1) as u64;
                    out.push(Request::Nack { frame: id, missing });
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BinaryHeap;

    /// Tiny deterministic generator so failures reproduce.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    /// 120 fps through a simulated network. Returns (delivered, keyframes sent, worst delay in us).
    fn simulate(loss: u64, delay_us: u64, jitter_us: u64, frames: u32) -> (u32, u32, u64) {
        let mut rng = Rng(0x9E3779B97F4A7C15 ^ loss);
        let mut tx = Packetizer::default();
        let mut rx = Reassembler::new();
        // (Reverse(arrival), seq, datagram)
        let mut net: BinaryHeap<(std::cmp::Reverse<u64>, u64, Vec<u8>)> = BinaryHeap::new();
        let mut back: BinaryHeap<(std::cmp::Reverse<u64>, u64, u32, Vec<u16>, bool)> = BinaryHeap::new();
        let (mut seq, mut want_key, mut keys, mut delivered, mut worst) = (0, true, 0, 0, 0);
        let mut last_id = None;
        let mut sent = 0;
        let mut t = 0u64;
        let end = frames as u64 * 8_333 + 1_000_000;
        while t < end {
            let send = |rng: &mut Rng, net: &mut BinaryHeap<_>, seq: &mut u64, f: Fragment| {
                *seq += 1;
                if !rng.chance(loss) {
                    let at = t + delay_us + if jitter_us > 0 { rng.next() % jitter_us } else { 0 };
                    net.push((std::cmp::Reverse(at), *seq, crate::wire::Datagram::Fragment(f).encode()));
                }
            };
            if sent < frames && t >= sent as u64 * 8_333 {
                let key = std::mem::take(&mut want_key);
                keys += key as u32;
                let len = if key { 150_000 } else { 1 + (rng.next() % 40_000) as usize };
                let body: Vec<u8> = (0..len).map(|i| (i as u32 ^ sent) as u8).collect();
                let id = tx.push(body, key, t).unwrap();
                for f in tx.fragments(id) {
                    send(&mut rng, &mut net, &mut seq, f);
                }
                sent += 1;
            }
            if t % 10_000 < 500 && !rng.chance(loss) {
                if let Some(l) = tx.latest() {
                    rx.saw(l);
                }
            }
            while back.peek().is_some_and(|b| b.0 .0 <= t) {
                let (_, _, frame, missing, key) = back.pop().unwrap();
                if key {
                    want_key = true;
                } else {
                    for f in tx.resend(frame, &missing) {
                        send(&mut rng, &mut net, &mut seq, f);
                    }
                }
            }
            while net.peek().is_some_and(|n| n.0 .0 <= t) {
                let (_, _, d) = net.pop().unwrap();
                let Some(crate::wire::Datagram::Fragment(f)) = crate::wire::Datagram::decode(&d) else { panic!() };
                rx.push(f, t);
            }
            while let Some(f) = rx.pop(t) {
                assert!(last_id.is_none_or(|l| f.id > l), "out of order");
                assert!(f.key || last_id == Some(f.id - 1), "gap without keyframe");
                assert!(f.data.iter().enumerate().all(|(i, &b)| b == (i as u32 ^ f.id) as u8), "corrupt");
                last_id = Some(f.id);
                delivered += 1;
                worst = worst.max(t - f.captured_us);
            }
            for r in rx.poll(t, delay_us * 2) {
                seq += 1;
                if !rng.chance(loss) {
                    let at = std::cmp::Reverse(t + delay_us);
                    back.push(match r {
                        Request::Nack { frame, missing } => (at, seq, frame, missing, false),
                        Request::Keyframe => (at, seq, 0, vec![], true),
                    });
                }
            }
            t += 500;
        }
        (delivered, keys, worst)
    }

    #[test]
    fn clean_network_is_perfect() {
        let (d, keys, worst) = simulate(0, 500, 0, 600);
        assert_eq!((d, keys), (600, 1));
        assert!(worst <= 1_500, "worst {worst}us");
    }

    #[test]
    fn reordering_is_not_loss() {
        let (d, keys, _) = simulate(0, 1_000, 1_000, 600);
        assert_eq!((d, keys), (600, 1));
    }

    #[test]
    fn wifi_loss_recovers_by_resending() {
        let (d, keys, worst) = simulate(2, 1_500, 1_000, 1200);
        assert!(d >= 1195, "delivered {d}");
        assert!(keys <= 2, "keyframes {keys}");
        assert!(worst < 60_000, "worst {worst}us");
    }

    #[test]
    fn heavy_loss_still_recovers() {
        let (d, _, _) = simulate(20, 3_000, 2_000, 1200);
        assert!(d > 700, "delivered {d}");
    }

    #[test]
    fn hostile_fragments_do_not_panic() {
        let mut r = Reassembler::new();
        for (index, count, n) in [(0, 0, 5), (5, 5, 5), (0, 65535, PAYLOAD), (0, 2, 3), (1, 2, PAYLOAD + 1)] {
            r.push(Fragment { frame: 0, index, count, key: true, captured_us: 0, data: &vec![0; n] }, 0);
        }
        assert!(r.pop(0).is_none());
        r.push(Fragment { frame: 0, index: 0, count: 2, key: true, captured_us: 0, data: &[0; PAYLOAD] }, 0);
        r.push(Fragment { frame: 0, index: 2, count: 3, key: true, captured_us: 0, data: &[0; 4] }, 0);
        assert!(r.pop(0).is_none());
    }
}

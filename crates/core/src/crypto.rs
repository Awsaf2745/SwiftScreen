//! Pairing and packet encryption.
//!
//! Both sides run SPAKE2 over a shared secret: the six-digit PIN the first time,
//! a random 256-bit token afterwards. A PIN never crosses the network and a
//! wrong guess costs a full connection attempt, so it cannot be brute-forced
//! offline. Traffic is then AES-256-GCM with one key per direction and channel.
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::sync::atomic::{AtomicU64, Ordering};

pub const TAG: usize = 16;

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub struct Pairing(Spake2<Ed25519Group>);

pub struct Keys {
    pub tcp_to_host: [u8; 32],
    pub tcp_to_client: [u8; 32],
    pub udp_to_host: [u8; 32],
    pub udp_to_client: [u8; 32],
}

impl Pairing {
    pub fn client(secret: &[u8]) -> (Self, Vec<u8>) {
        let (s, m) = Spake2::<Ed25519Group>::start_a(
            &Password::new(secret),
            &Identity::new(b"swiftscreen client"),
            &Identity::new(b"swiftscreen host"),
        );
        (Self(s), m)
    }

    pub fn host(secret: &[u8]) -> (Self, Vec<u8>) {
        let (s, m) = Spake2::<Ed25519Group>::start_b(
            &Password::new(secret),
            &Identity::new(b"swiftscreen client"),
            &Identity::new(b"swiftscreen host"),
        );
        (Self(s), m)
    }

    /// `transcript` is everything exchanged in the clear, binding it to the keys.
    pub fn finish(self, peer: &[u8], transcript: &[u8]) -> Option<Keys> {
        let shared = self.0.finish(peer).ok()?;
        let hk = Hkdf::<Sha256>::new(Some(transcript), &shared);
        let key = |label: &[u8]| {
            let mut k = [0; 32];
            hk.expand(label, &mut k).expect("valid length");
            k
        };
        Some(Keys {
            tcp_to_host: key(b"tcp c2h"),
            tcp_to_client: key(b"tcp h2c"),
            udp_to_host: key(b"udp c2h"),
            udp_to_client: key(b"udp h2c"),
        })
    }
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut n = [0; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    n
}

pub struct Sealer {
    cipher: Aes256Gcm,
    counter: AtomicU64,
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self { cipher: Aes256Gcm::new(key.into()), counter: AtomicU64::new(0) }
    }

    /// Encrypts in place, appends the tag and returns the counter used.
    pub fn seal(&self, buf: &mut Vec<u8>, from: usize) -> u64 {
        let c = self.counter.fetch_add(1, Ordering::Relaxed);
        self.seal_with(c, buf, from);
        c
    }

    fn seal_with(&self, c: u64, buf: &mut Vec<u8>, from: usize) {
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce(c)), b"", &mut buf[from..])
            .expect("message within AES-GCM limits");
        buf.extend_from_slice(&tag);
    }

    /// `[session u32][counter u64][ciphertext][tag]`
    pub fn datagram(&self, session: u32, plain: &[u8]) -> Vec<u8> {
        let mut b = Vec::with_capacity(plain.len() + 12 + TAG);
        let c = self.counter.fetch_add(1, Ordering::Relaxed);
        b.extend_from_slice(&session.to_le_bytes());
        b.extend_from_slice(&c.to_le_bytes());
        b.extend_from_slice(plain);
        self.seal_with(c, &mut b, 12);
        b
    }
}

pub struct Opener {
    cipher: Aes256Gcm,
    newest: u64,
    seen: u128,
}

impl Opener {
    pub fn new(key: &[u8; 32]) -> Self {
        Self { cipher: Aes256Gcm::new(key.into()), newest: 0, seen: 0 }
    }

    pub fn open<'a>(&self, counter: u64, buf: &'a mut [u8]) -> Option<&'a [u8]> {
        let n = buf.len().checked_sub(TAG)?;
        let (data, tag) = buf.split_at_mut(n);
        self.cipher
            .decrypt_in_place_detached(Nonce::from_slice(&nonce(counter)), b"", data, Tag::from_slice(tag))
            .ok()?;
        Some(data)
    }

    /// Opens a UDP datagram, rejecting other sessions, forgeries and replays.
    pub fn datagram<'a>(&mut self, session: u32, buf: &'a mut [u8]) -> Option<&'a [u8]> {
        if buf.len() < 12 + TAG || buf[..4] != session.to_le_bytes() {
            return None;
        }
        let c = u64::from_le_bytes(buf[4..12].try_into().unwrap());
        if self.newest.saturating_sub(c) >= 128 || (c <= self.newest && self.seen >> (self.newest - c) & 1 == 1) {
            return None;
        }
        let n = buf.len();
        self.open(c, &mut buf[12..])?;
        if c > self.newest {
            let shift = c - self.newest;
            self.seen = if shift < 128 { self.seen << shift } else { 0 };
            self.newest = c;
        }
        self.seen |= 1 << (self.newest - c);
        Some(&buf[12..n - TAG])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(a: &[u8], b: &[u8]) -> (Keys, Keys) {
        let (c, cm) = Pairing::client(a);
        let (h, hm) = Pairing::host(b);
        (c.finish(&hm, b"t").unwrap(), h.finish(&cm, b"t").unwrap())
    }

    #[test]
    fn same_pin_same_keys_wrong_pin_differs() {
        let (c, h) = pair(b"123456", b"123456");
        assert_eq!(c.udp_to_client, h.udp_to_client);
        assert_ne!(c.udp_to_client, c.udp_to_host);
        let (c, h) = pair(b"123456", b"123457");
        assert_ne!(c.tcp_to_host, h.tcp_to_host);
    }

    #[test]
    fn datagrams_reject_replay_tamper_and_other_sessions() {
        let s = Sealer::new(&[1; 32]);
        let mut o = Opener::new(&[1; 32]);
        let a = s.datagram(5, b"one");
        let b = s.datagram(5, b"two");
        assert_eq!(o.datagram(5, &mut b.clone()), Some(&b"two"[..]));
        assert_eq!(o.datagram(5, &mut a.clone()), Some(&b"one"[..])); // reordered is fine
        assert_eq!(o.datagram(5, &mut a.clone()), None); // replay
        let mut c = s.datagram(5, b"three");
        assert_eq!(o.datagram(6, &mut c.clone()), None);
        c[13] ^= 1;
        assert_eq!(o.datagram(5, &mut c), None);
        // A forged far-future counter must not advance the window.
        let mut f = s.datagram(5, b"x");
        f[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(o.datagram(5, &mut f), None);
        assert!(o.datagram(5, &mut s.datagram(5, b"ok")).is_some());
    }
}

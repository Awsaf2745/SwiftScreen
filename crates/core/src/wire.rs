//! Hand-rolled little-endian messages. Everything here is parsed only after
//! authentication, but the parser still never panics on malformed input.

pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    pub fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
    pub fn string(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        Some(String::from_utf8_lossy(self.bytes(n)?).into_owned())
    }
}

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    pub fn u16(self, v: u16) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u32(self, v: u32) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u64(self, v: u64) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn bytes(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }
    pub fn string(self, s: &str) -> Self {
        let mut end = s.len().min(1024);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16).bytes(&s.as_bytes()[..end])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    // Client -> host
    StreamRequest { width: u32, height: u32, hz: u32 },
    Key { scan: u16, extended: bool, down: bool },
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward. Position is 0..=65535 across the display.
    Button { button: u8, down: bool, x: u16, y: u16 },
    Wheel { delta: i16, horizontal: bool },
    /// Fragments lost per thousand since the previous report, and what the viewer sees.
    Stats { loss: u16, fps: u16, latency_us: u32 },
    // Host -> client
    Welcome { token: [u8; 32], session: u32 },
    StreamInfo { width: u32, height: u32, hz: u32 },
    CursorShape { hot_x: u16, hot_y: u16, width: u16, height: u16, bgra: Vec<u8> },
    Error(String),
    // Either way
    Bye,
}

impl Control {
    pub fn encode(&self) -> Vec<u8> {
        let w = Writer::default();
        match self {
            Control::StreamRequest { width, height, hz } => w.u8(1).u32(*width).u32(*height).u32(*hz),
            Control::Key { scan, extended, down } => w.u8(2).u16(*scan).u8(*extended as u8).u8(*down as u8),
            Control::Button { button, down, x, y } => w.u8(3).u8(*button).u8(*down as u8).u16(*x).u16(*y),
            Control::Wheel { delta, horizontal } => w.u8(4).u16(*delta as u16).u8(*horizontal as u8),
            Control::Stats { loss, fps, latency_us } => w.u8(5).u16(*loss).u16(*fps).u32(*latency_us),
            Control::Welcome { token, session } => w.u8(0x81).bytes(token).u32(*session),
            Control::StreamInfo { width, height, hz } => w.u8(0x82).u32(*width).u32(*height).u32(*hz),
            Control::CursorShape { hot_x, hot_y, width, height, bgra } => {
                w.u8(0x83).u16(*hot_x).u16(*hot_y).u16(*width).u16(*height).bytes(bgra)
            }
            Control::Error(s) => w.u8(0x84).string(s),
            Control::Bye => w.u8(0xff),
        }
        .0
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        Some(match r.u8()? {
            1 => Control::StreamRequest { width: r.u32()?, height: r.u32()?, hz: r.u32()? },
            2 => Control::Key { scan: r.u16()?, extended: r.u8()? != 0, down: r.u8()? != 0 },
            3 => Control::Button { button: r.u8()?, down: r.u8()? != 0, x: r.u16()?, y: r.u16()? },
            4 => Control::Wheel { delta: r.u16()? as i16, horizontal: r.u8()? != 0 },
            5 => Control::Stats { loss: r.u16()?, fps: r.u16()?, latency_us: r.u32()? },
            0x81 => Control::Welcome { token: r.array()?, session: r.u32()? },
            0x82 => Control::StreamInfo { width: r.u32()?, height: r.u32()?, hz: r.u32()? },
            0x83 => {
                let (hot_x, hot_y, width, height) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
                if width == 0 || height == 0 || width > 512 || height > 512 {
                    return None;
                }
                let bgra = r.bytes(width as usize * height as usize * 4)?.to_vec();
                Control::CursorShape { hot_x, hot_y, width, height, bgra }
            }
            0x84 => Control::Error(r.string()?),
            0xff => Control::Bye,
            _ => return None,
        })
    }
}

/// Decrypted contents of one UDP datagram.
#[derive(Debug, Clone, PartialEq)]
pub enum Datagram<'a> {
    // Client -> host
    /// Opens the client's firewall and tells the host where to send video.
    Hello,
    /// Resend these fragments; an empty list means the whole frame.
    Nack { frame: u32, missing: Vec<u16> },
    NeedKeyframe,
    Ping { sent_us: u64 },
    MouseMove { x: u16, y: u16 },
    // Host -> client
    Fragment(Fragment<'a>),
    /// Newest frame sent, so that a lost tail is noticed even when nothing follows it.
    Latest { frame: u32 },
    Pong { sent_us: u64, host_us: u64 },
    Cursor { x: i32, y: i32, visible: bool },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fragment<'a> {
    pub frame: u32,
    pub index: u16,
    pub count: u16,
    pub key: bool,
    pub captured_us: u64,
    pub data: &'a [u8],
}

impl<'a> Datagram<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let w = Writer(Vec::with_capacity(1280));
        match self {
            Datagram::Hello => w.u8(1),
            Datagram::Nack { frame, missing } => {
                let mut w = w.u8(2).u32(*frame);
                for m in missing.iter().take(500) {
                    w = w.u16(*m);
                }
                w
            }
            Datagram::NeedKeyframe => w.u8(3),
            Datagram::Ping { sent_us } => w.u8(4).u64(*sent_us),
            Datagram::MouseMove { x, y } => w.u8(5).u16(*x).u16(*y),
            Datagram::Fragment(f) => {
                w.u8(0x81).u32(f.frame).u16(f.index).u16(f.count).u8(f.key as u8).u64(f.captured_us).bytes(f.data)
            }
            Datagram::Latest { frame } => w.u8(0x82).u32(*frame),
            Datagram::Pong { sent_us, host_us } => w.u8(0x83).u64(*sent_us).u64(*host_us),
            Datagram::Cursor { x, y, visible } => w.u8(0x84).u32(*x as u32).u32(*y as u32).u8(*visible as u8),
        }
        .0
    }

    pub fn decode(data: &'a [u8]) -> Option<Self> {
        let mut r = Reader(data);
        Some(match r.u8()? {
            1 => Datagram::Hello,
            2 => {
                let frame = r.u32()?;
                let mut missing = Vec::new();
                while let Some(m) = r.u16() {
                    missing.push(m);
                }
                Datagram::Nack { frame, missing }
            }
            3 => Datagram::NeedKeyframe,
            4 => Datagram::Ping { sent_us: r.u64()? },
            5 => Datagram::MouseMove { x: r.u16()?, y: r.u16()? },
            0x81 => Datagram::Fragment(Fragment {
                frame: r.u32()?,
                index: r.u16()?,
                count: r.u16()?,
                key: r.u8()? != 0,
                captured_us: r.u64()?,
                data: r.0,
            }),
            0x82 => Datagram::Latest { frame: r.u32()? },
            0x83 => Datagram::Pong { sent_us: r.u64()?, host_us: r.u64()? },
            0x84 => Datagram::Cursor { x: r.u32()? as i32, y: r.u32()? as i32, visible: r.u8()? != 0 },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_round_trip_and_truncation() {
        for m in [
            Control::StreamRequest { width: 1920, height: 1080, hz: 120 },
            Control::Key { scan: 0x1d, extended: true, down: false },
            Control::Button { button: 2, down: true, x: 65535, y: 7 },
            Control::Wheel { delta: -120, horizontal: false },
            Control::Stats { loss: 3, fps: 120, latency_us: 9000 },
            Control::Welcome { token: [7; 32], session: 99 },
            Control::StreamInfo { width: 1, height: 2, hz: 3 },
            Control::CursorShape { hot_x: 1, hot_y: 2, width: 2, height: 1, bgra: vec![9; 8] },
            Control::Error("no".into()),
            Control::Bye,
        ] {
            let e = m.encode();
            assert_eq!(Control::decode(&e), Some(m));
            for n in 0..e.len() {
                _ = Control::decode(&e[..n]); // must not panic
            }
        }
    }

    #[test]
    fn datagram_round_trip() {
        for m in [
            Datagram::Hello,
            Datagram::Nack { frame: 5, missing: vec![1, 9] },
            Datagram::MouseMove { x: 1, y: 2 },
            Datagram::Fragment(Fragment { frame: 1, index: 2, count: 3, key: true, captured_us: 4, data: b"abc" }),
            Datagram::Cursor { x: -4, y: 8, visible: true },
            Datagram::Pong { sent_us: 1, host_us: 2 },
        ] {
            assert_eq!(Datagram::decode(&m.encode()), Some(m));
        }
    }
}

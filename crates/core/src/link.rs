//! The TCP control channel: handshake, then encrypted length-prefixed messages.
use crate::crypto::{Keys, Opener, Pairing, Sealer, TAG};
use crate::wire::{Control, Reader, Writer};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Networking::WinSock::{setsockopt, SOCKET, SOL_SOCKET, SO_RCVBUF, SO_SNDBUF};

const MAGIC: &[u8] = b"SWSC";
const VERSION: u16 = 1;
const MAX_MESSAGE: usize = 2 << 20;
/// Sent instead of a length when the client's secret did not match.
const REJECTED: u32 = u32::MAX;

#[derive(Debug)]
pub enum LinkError {
    Io(io::Error),
    Protocol(&'static str),
    Busy,
    NeedPin,
    WrongPin,
}

impl From<io::Error> for LinkError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Connection problem: {e}"),
            Self::Protocol(s) => write!(f, "{s}"),
            Self::Busy => write!(f, "That PC is already sharing with another device."),
            Self::NeedPin => write!(f, "Enter the PIN shown on the host."),
            Self::WrongPin => write!(f, "That PIN didn't match. Check the host's window and try again."),
        }
    }
}

fn send_plain(s: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    let mut b = (data.len() as u16).to_le_bytes().to_vec();
    b.extend_from_slice(data);
    s.write_all(&b)
}

fn recv_plain(s: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut n = [0; 2];
    s.read_exact(&mut n)?;
    let n = u16::from_le_bytes(n) as usize;
    if n > 2048 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0; n];
    s.read_exact(&mut b)?;
    Ok(b)
}

pub struct LinkWriter {
    inner: Mutex<TcpStream>,
    sealer: Sealer,
}

impl LinkWriter {
    pub fn send(&self, m: &Control) -> io::Result<()> {
        let mut b = vec![0; 4];
        b.extend_from_slice(&m.encode());
        let mut s = self.inner.lock().unwrap();
        // Sealed under the lock so counters match the order on the wire.
        self.sealer.seal(&mut b, 4);
        let n = (b.len() - 4) as u32;
        b[..4].copy_from_slice(&n.to_le_bytes());
        s.write_all(&b)
    }

    pub fn close(&self) {
        if let Ok(s) = self.inner.lock() {
            _ = s.shutdown(Shutdown::Both);
        }
    }
}

pub struct LinkReader {
    inner: TcpStream,
    opener: Opener,
    counter: u64,
}

impl LinkReader {
    pub fn set_timeout(&self, t: Option<Duration>) {
        _ = self.inner.set_read_timeout(t);
    }

    pub fn recv(&mut self) -> Result<Control, LinkError> {
        let mut n = [0; 4];
        self.inner.read_exact(&mut n)?;
        let n = u32::from_le_bytes(n);
        if n == REJECTED {
            return Err(LinkError::WrongPin);
        }
        let n = n as usize;
        if !(TAG..=MAX_MESSAGE).contains(&n) {
            return Err(LinkError::Protocol("Unexpected data from the other PC."));
        }
        let mut b = vec![0; n];
        self.inner.read_exact(&mut b)?;
        let plain = self.opener.open(self.counter, &mut b).ok_or(LinkError::WrongPin)?;
        self.counter += 1;
        Control::decode(plain).ok_or(LinkError::Protocol("The two apps are different versions."))
    }
}

pub struct Link {
    pub writer: LinkWriter,
    pub reader: LinkReader,
    pub keys: Keys,
    pub peer_id: [u8; 16],
    pub peer_name: String,
}

fn hello(id: &[u8; 16], name: &str, status: u8) -> Vec<u8> {
    Writer::default().bytes(MAGIC).u16(VERSION).bytes(id).string(name).u8(status).0
}

fn parse_hello(b: &[u8]) -> Result<([u8; 16], String, u8), LinkError> {
    let mut r = Reader(b);
    if r.bytes(4) != Some(MAGIC) {
        return Err(LinkError::Protocol("That isn't a SwiftScreen host."));
    }
    if r.u16() != Some(VERSION) {
        return Err(LinkError::Protocol("The two apps are different versions. Update both."));
    }
    let bad = LinkError::Protocol("Unexpected data from the other PC.");
    match (r.array(), r.string(), r.u8()) {
        (Some(id), Some(name), Some(s)) => Ok((id, name.chars().filter(|c| !c.is_control()).take(64).collect(), s)),
        _ => Err(bad),
    }
}

fn assemble(s: TcpStream, keys: Keys, host: bool, peer_id: [u8; 16], peer_name: String) -> Result<Link, LinkError> {
    let (out, inp) =
        if host { (&keys.tcp_to_client, &keys.tcp_to_host) } else { (&keys.tcp_to_host, &keys.tcp_to_client) };
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(Link {
        writer: LinkWriter { inner: Mutex::new(s.try_clone()?), sealer: Sealer::new(out) },
        reader: LinkReader { inner: s, opener: Opener::new(inp), counter: 0 },
        keys,
        peer_id,
        peer_name,
    })
}

/// Client side. `token` looks up a secret saved from an earlier pairing.
pub fn connect(
    mut s: TcpStream,
    id: &[u8; 16],
    name: &str,
    pin: Option<&str>,
    token: impl FnOnce(&[u8; 16]) -> Option<[u8; 32]>,
) -> Result<Link, LinkError> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mine = hello(id, name, 0);
    send_plain(&mut s, &mine)?;
    let theirs = recv_plain(&mut s)?;
    let (host_id, host_name, status) = parse_hello(&theirs)?;
    if status == 2 {
        return Err(LinkError::Busy);
    }
    let saved = if status == 0 { token(&host_id) } else { None };
    let (kind, secret) = match (&saved, pin) {
        (Some(t), _) => (1u8, t.to_vec()),
        (None, Some(p)) if !p.is_empty() => (0, p.as_bytes().to_vec()),
        _ => return Err(LinkError::NeedPin),
    };
    let (pairing, a) = Pairing::client(&secret);
    send_plain(&mut s, &Writer::default().u8(kind).bytes(&a).0)?;
    let b = recv_plain(&mut s)?;
    let keys = pairing.finish(&b, &[mine, theirs].concat()).ok_or(LinkError::WrongPin)?;
    assemble(s, keys, false, host_id, host_name)
}

pub struct Accept<'a> {
    pub id: &'a [u8; 16],
    pub name: &'a str,
    pub busy: bool,
    pub pin: &'a str,
}

/// Host side. Returns the link and the client's first message, which proves it
/// knew the secret. `WrongPin` must be counted by the caller to limit guessing.
pub fn accept(
    mut s: TcpStream,
    a: Accept,
    token: impl FnOnce(&[u8; 16]) -> Option<[u8; 32]>,
) -> Result<(Link, Control), LinkError> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let theirs = recv_plain(&mut s)?;
    let (client_id, client_name, _) = parse_hello(&theirs)?;
    let saved = token(&client_id);
    let status = if a.busy { 2 } else { saved.is_none() as u8 };
    let mine = hello(a.id, a.name, status);
    send_plain(&mut s, &mine)?;
    if a.busy {
        return Err(LinkError::Busy);
    }
    let m = recv_plain(&mut s)?;
    let (kind, peer) = m.split_first().ok_or(LinkError::Protocol("Empty pairing message"))?;
    let secret = match (kind, saved) {
        (1, Some(t)) => t.to_vec(),
        (0, _) => a.pin.as_bytes().to_vec(),
        _ => return Err(LinkError::Protocol("Unknown pairing method")),
    };
    let (pairing, b) = Pairing::host(&secret);
    send_plain(&mut s, &b)?;
    let keys = pairing.finish(peer, &[theirs, mine].concat()).ok_or(LinkError::WrongPin)?;
    let mut raw = s.try_clone()?;
    let mut link = assemble(s, keys, true, client_id, client_name)?;
    match link.reader.recv() {
        Ok(first) => Ok((link, first)),
        Err(e) => {
            if matches!(e, LinkError::WrongPin) {
                _ = raw.write_all(&REJECTED.to_le_bytes());
            }
            Err(e)
        }
    }
}

/// Large buffers absorb keyframe bursts that arrive faster than we are scheduled.
pub fn tune_udp(s: &UdpSocket) {
    let size = (4i32 << 20).to_ne_bytes();
    for opt in [SO_RCVBUF, SO_SNDBUF] {
        unsafe { setsockopt(SOCKET(s.as_raw_socket() as usize), SOL_SOCKET, opt, Some(&size)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    type HostResult = Result<(Link, Control), LinkError>;

    fn run(host_pin: &'static str, pin: Option<&str>, token: [Option<[u8; 32]>; 2]) -> (Result<Control, LinkError>, HostResult) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let a = Accept { id: &[1; 16], name: "host", busy: false, pin: host_pin };
            let r = accept(l.accept().unwrap().0, a, |_| token[0]);
            if let Ok((link, _)) = &r {
                link.writer.send(&Control::Error("hi".into())).unwrap();
            }
            r
        });
        let c = connect(TcpStream::connect(addr).unwrap(), &[2; 16], "client", pin, |_| token[1]).and_then(|mut l| {
            l.writer.send(&Control::StreamRequest { width: 1, height: 2, hz: 3 })?;
            l.reader.recv()
        });
        (c, t.join().unwrap())
    }

    #[test]
    fn pairs_with_pin_or_token_and_rejects_the_rest() {
        let (c, h) = run("123456", Some("123456"), [None, None]);
        assert_eq!(c.unwrap(), Control::Error("hi".into()));
        let (link, first) = h.unwrap();
        assert_eq!((link.peer_name.as_str(), first), ("client", Control::StreamRequest { width: 1, height: 2, hz: 3 }));

        let (c, h) = run("123456", Some("000000"), [None, None]);
        assert!(matches!(c, Err(LinkError::WrongPin)), "{c:?}");
        assert!(matches!(h, Err(LinkError::WrongPin)));

        let t = Some([9; 32]);
        assert!(run("123456", None, [t, t]).0.is_ok());
        assert!(matches!(run("123456", None, [None, t]).0, Err(LinkError::NeedPin)));
        assert!(matches!(run("123456", None, [t, Some([8; 32])]).0, Err(LinkError::WrongPin)));
    }
}

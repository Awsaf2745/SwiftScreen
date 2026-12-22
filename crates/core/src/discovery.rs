//! Finds hosts on the local network with a small UDP broadcast.
use crate::wire::{Reader, Writer};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const ASK: &[u8] = b"SWSCFIND";
const ANSWER: &[u8] = b"SWSCHERE";

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: [u8; 16],
    pub name: String,
    pub addr: SocketAddr,
}

/// The host's reply to a discovery datagram, if `data` is one. Queries are
/// padded so the reply is never larger than the question.
pub fn answer(data: &[u8], id: &[u8; 16], name: &str) -> Option<Vec<u8>> {
    if data.len() < 128 || !data.starts_with(ASK) {
        return None;
    }
    let short: String = name.chars().take(20).collect();
    Some(Writer::default().bytes(ANSWER).bytes(&data[8..16]).bytes(id).string(&short).0)
}

/// This PC's IPv4 addresses, most useful first: real Ethernet and Wi-Fi
/// adapters with a router behind them, then VPNs and virtual switches.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 32 * 1024u32;
    let mut buf: Vec<u64> = vec![];
    for _ in 0..3 {
        buf.resize(size as usize / 8 + 1, 0);
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        match unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(first), &mut size) } {
            0 => {}
            111 => continue, // ERROR_BUFFER_OVERFLOW: `size` now says how much
            _ => return vec![],
        }
        let mut found = vec![];
        let mut a = first as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(ad) = unsafe { a.as_ref() } {
            a = ad.Next;
            if ad.OperStatus != IfOperStatusUp {
                continue;
            }
            let physical = matches!(ad.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211);
            let routed = !ad.FirstGatewayAddress.is_null();
            let mut u = ad.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH;
            while let Some(un) = unsafe { u.as_ref() } {
                u = un.Next;
                let sa = un.Address.lpSockaddr as *const SOCKADDR_IN;
                let ip = Ipv4Addr::from(u32::from_be(unsafe { (*sa).sin_addr.S_un.S_addr }));
                if !ip.is_loopback() {
                    found.push((!(physical && routed), !physical, ip.is_link_local(), ip));
                }
            }
        }
        found.sort();
        return found.into_iter().map(|f| f.3).collect();
    }
    vec![]
}

/// Blocks for `wait`, returning every host that answered. `known` addresses are
/// asked directly, since broadcasts don't cross VPNs or routers.
pub fn search(port: u16, known: &[SocketAddr], wait: Duration) -> Vec<Found> {
    let nonce: [u8; 8] = crate::util::random();
    let mut ask = Writer::default().bytes(ASK).bytes(&nonce).0;
    ask.resize(160, 0);
    // One socket per adapter: a broadcast only leaves through the one it is bound to.
    let sockets: Vec<UdpSocket> = local_addresses()
        .into_iter()
        .chain(Some(Ipv4Addr::LOCALHOST))
        .filter_map(|ip| {
            let s = UdpSocket::bind((ip, 0)).ok()?;
            s.set_broadcast(true).ok()?;
            s.set_nonblocking(true).ok()?;
            let to = if ip.is_loopback() { ip } else { Ipv4Addr::BROADCAST };
            s.send_to(&ask, (to, port)).ok()?;
            Some(s)
        })
        .collect();
    let direct = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok().filter(|s| s.set_nonblocking(true).is_ok());
    if let Some(s) = &direct {
        for a in known {
            _ = s.send_to(&ask, a);
        }
    }
    let mut found: Vec<Found> = vec![];
    let end = Instant::now() + wait;
    let mut buf = [0; 256];
    while Instant::now() < end {
        for s in sockets.iter().chain(&direct) {
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                let mut r = Reader(&buf[..n]);
                if r.bytes(8) != Some(ANSWER) || r.bytes(8) != Some(&nonce) {
                    continue;
                }
                if let (Some(id), Some(name)) = (r.array(), r.string()) {
                    let name = name.chars().filter(|c| !c.is_control()).collect();
                    if !found.iter().any(|f| f.id == id) {
                        found.push(Found { id, name, addr: from });
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_addresses_and_ignores_strays() {
        let all = super::local_addresses();
        println!("{all:?}");
        assert!(all.iter().all(|a| !a.is_loopback() && !a.is_unspecified()));
        assert!(super::answer(&[0; 200], &[1; 16], "x").is_none());
        assert!(super::answer(b"SWSCFIND12345678", &[1; 16], "x").is_none(), "unpadded queries could be abused");
    }
}

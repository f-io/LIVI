// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::time::Duration;

pub const ADDR: usize = 24;
pub const PAIR: usize = 2 * ADDR;
pub const REQUEST_MAX: usize = 4 + 16 * 16 + ADDR + 4;

pub type Addr = [u8; ADDR];

pub fn put(addr: Option<&SocketAddr>) -> Addr {
    let mut out = [0u8; ADDR];
    match addr {
        Some(SocketAddr::V4(a)) => {
            out[0] = 4;
            out[2..4].copy_from_slice(&a.port().to_be_bytes());
            out[8..12].copy_from_slice(&a.ip().octets());
        }
        Some(SocketAddr::V6(a)) => {
            out[0] = 6;
            out[2..4].copy_from_slice(&a.port().to_be_bytes());
            out[4..8].copy_from_slice(&a.scope_id().to_be_bytes());
            out[8..24].copy_from_slice(&a.ip().octets());
        }
        None => {}
    }
    out
}

pub fn get(b: &[u8]) -> Option<SocketAddr> {
    let b: &Addr = b.get(..ADDR)?.try_into().ok()?;
    let port = u16::from_be_bytes([b[2], b[3]]);
    match b[0] {
        4 => {
            let ip = Ipv4Addr::new(b[8], b[9], b[10], b[11]);
            Some(SocketAddr::V4(SocketAddrV4::new(ip, port)))
        }
        6 => {
            let scope = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
            let ip: [u8; 16] = b[8..24].try_into().ok()?;
            Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(ip),
                port,
                0,
                scope,
            )))
        }
        _ => None,
    }
}

#[cfg(any(feature = "host", test))]
pub fn pair(first: &SocketAddr, second: &SocketAddr) -> [u8; PAIR] {
    let mut out = [0u8; PAIR];
    out[..ADDR].copy_from_slice(&put(Some(first)));
    out[ADDR..].copy_from_slice(&put(Some(second)));
    out
}

pub fn split(b: &[u8]) -> Option<(SocketAddr, SocketAddr)> {
    Some((get(b)?, get(b.get(ADDR..PAIR)?)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    ListenTcp(u16),
    BindUdp { port: u16, groups: Vec<Ipv6Addr> },
    Connect { to: SocketAddr, within: Duration },
    Route(SocketAddr),
}

const LISTEN_TCP: u8 = 1;
const BIND_UDP: u8 = 2;
const CONNECT: u8 = 3;
const ROUTE: u8 = 4;

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(REQUEST_MAX);
        match self {
            Request::ListenTcp(port) => {
                out.push(LISTEN_TCP);
                out.extend_from_slice(&port.to_be_bytes());
            }
            Request::BindUdp { port, groups } => {
                out.push(BIND_UDP);
                out.extend_from_slice(&port.to_be_bytes());
                out.push(groups.len().min(16) as u8);
                for group in groups.iter().take(16) {
                    out.extend_from_slice(&group.octets());
                }
            }
            Request::Connect { to, within } => {
                out.push(CONNECT);
                out.extend_from_slice(&put(Some(to)));
                let ms = within.as_millis().min(u32::MAX as u128) as u32;
                out.extend_from_slice(&ms.to_be_bytes());
            }
            Request::Route(to) => {
                out.push(ROUTE);
                out.extend_from_slice(&put(Some(to)));
            }
        }
        out
    }

    #[cfg(any(feature = "host", test))]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let port = || Some(u16::from_be_bytes([*b.get(1)?, *b.get(2)?]));
        match *b.first()? {
            LISTEN_TCP => Some(Request::ListenTcp(port()?)),
            BIND_UDP => {
                let count = *b.get(3)? as usize;
                let groups = (0..count)
                    .map(|i| {
                        let at = 4 + i * 16;
                        let ip: [u8; 16] = b.get(at..at + 16)?.try_into().ok()?;
                        Some(Ipv6Addr::from(ip))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Request::BindUdp {
                    port: port()?,
                    groups,
                })
            }
            CONNECT => {
                let to = get(b.get(1..1 + ADDR)?)?;
                let ms: [u8; 4] = b.get(1 + ADDR..5 + ADDR)?.try_into().ok()?;
                let within = Duration::from_millis(u64::from(u32::from_be_bytes(ms)));
                Some(Request::Connect { to, within })
            }
            ROUTE => Some(Request::Route(get(b.get(1..1 + ADDR)?)?)),
            _ => None,
        }
    }
}

#[cfg(any(feature = "host", test))]
pub fn status(code: i32) -> [u8; 4] {
    code.to_be_bytes()
}

pub fn code(b: &[u8]) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(..4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_keep_family_port_and_scope() {
        for text in ["[fe80::1%1275068417]:7000", "10.1.2.3:5000", "[::]:0"] {
            let a: SocketAddr = text.parse().unwrap();
            assert_eq!(get(&put(Some(&a))), Some(a));
        }
        assert_eq!(get(&put(None)), None);
        let a: SocketAddr = "[fe80::2%9]:1".parse().unwrap();
        let b: SocketAddr = "[fe80::3%9]:2".parse().unwrap();
        assert_eq!(split(&pair(&a, &b)), Some((a, b)));
    }

    #[test]
    fn requests_read_back_as_sent() {
        let requests = [
            Request::ListenTcp(7000),
            Request::BindUdp {
                port: 5353,
                groups: vec!["ff02::fb".parse().unwrap()],
            },
            Request::BindUdp {
                port: 0,
                groups: vec![],
            },
            Request::Connect {
                to: "[fe80::1%5]:443".parse().unwrap(),
                within: Duration::from_secs(5),
            },
            Request::Route("10.10.0.5:0".parse().unwrap()),
        ];
        for r in requests {
            assert_eq!(Request::decode(&r.encode()), Some(r));
        }
        assert_eq!(Request::decode(&[9]), None);
        assert_eq!(code(&status(-110)), Some(-110));
    }
}

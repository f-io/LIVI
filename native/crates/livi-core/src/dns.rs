// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_mdns::wire::{self, CLASS_IN};

const CNAME: u16 = 5;
const SRV: u16 = 33;
const HEADER: usize = 12;
const NO_SUCH_NAME: u8 = 3;
const MAX_ANSWER: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Offline(String),
    Refused(u8),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
}

pub async fn cname(name: &str) -> Result<Option<String>, Error> {
    let answer = ask(name, CNAME).await.map_err(Error::Offline)?;
    let (_, at) = record(&answer, CNAME)?.unzip();
    Ok(at.and_then(|at| read_name(&answer, at)).map(|(n, _)| n))
}

pub async fn srv(name: &str) -> Result<Option<Target>, Error> {
    let answer = ask(name, SRV).await.map_err(Error::Offline)?;
    Ok(record(&answer, SRV)?.and_then(|(len, at)| {
        let port = u16_at(&answer, at + 4).filter(|_| len > 6)?;
        let (host, _) = read_name(&answer, at + 6)?;
        Some(Target { host, port }).filter(|t| !t.host.is_empty())
    }))
}

fn u16_at(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

fn read_name(p: &[u8], at: usize) -> Option<(String, usize)> {
    let (labels, end) = wire::read_name(p, at)?;
    let mut out = String::new();
    let mut rest = labels.as_slice();
    while let Some((&len, tail)) = rest.split_first().filter(|(len, _)| **len > 0) {
        let (label, next) = tail.split_at(len.into());
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(&String::from_utf8_lossy(label));
        rest = next;
    }
    Some((out, end))
}

fn record(p: &[u8], kind: u16) -> Result<Option<(usize, usize)>, Error> {
    match code(p) {
        Some(code) => Err(Error::Refused(code)),
        None => Ok(find_record(p, kind)),
    }
}

fn code(p: &[u8]) -> Option<u8> {
    let code = p.get(3)? & 0x0f;
    (code != 0 && code != NO_SUCH_NAME).then_some(code)
}

fn find_record(p: &[u8], kind: u16) -> Option<(usize, usize)> {
    let mut at = HEADER;
    for _ in 0..u16_at(p, 4)? {
        at = read_name(p, at)?.1 + 4;
    }
    for _ in 0..u16_at(p, 6)? {
        at = read_name(p, at)?.1;
        let len = u16_at(p, at + 8)? as usize;
        if u16_at(p, at)? == kind {
            return Some((len, at + 10));
        }
        at += 10 + len;
    }
    None
}

#[cfg(not(target_os = "android"))]
fn question(id: [u8; 2], name: &str, kind: u16) -> Vec<u8> {
    let mut q = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    let labels: Vec<&str> = name.split('.').filter(|l| !l.is_empty()).collect();
    q.extend_from_slice(wire::Name::of(&labels).wire());
    q.extend_from_slice(&kind.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    q
}

#[cfg(not(target_os = "android"))]
async fn ask(name: &str, kind: u16) -> Result<Vec<u8>, String> {
    let conf = tokio::fs::read_to_string("/etc/resolv.conf")
        .await
        .map_err(|e| format!("resolv.conf: {e}"))?;
    let mut asked = tokio::task::JoinSet::new();
    for server in conf.lines().filter_map(|l| {
        l.trim()
            .strip_prefix("nameserver")?
            .split_whitespace()
            .next()
    }) {
        let (server, name) = (server.to_string(), name.to_string());
        asked.spawn(async move {
            ask_server(&server, &name, kind)
                .await
                .map_err(|e| format!("DNS server {server}: {e}"))
        });
    }
    let mut last = Err("no DNS server".to_string());
    while let Some(answer) = asked.join_next().await {
        let answer = answer.map_err(|e| e.to_string())?;
        if answer.as_ref().is_ok_and(|a| code(a).is_none()) {
            return answer;
        }
        if last.is_err() {
            last = answer;
        }
    }
    last
}

#[cfg(not(target_os = "android"))]
async fn ask_server(server: &str, name: &str, kind: u16) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::time::Duration;

    let to = tokio::net::lookup_host((server, 53))
        .await?
        .next()
        .ok_or(ErrorKind::NotFound)?;
    let socket = if to.is_ipv4() {
        tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?
    } else {
        tokio::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await?
    };
    socket.connect(to).await?;
    let id = livi_crypto::random_bytes::<2>();
    socket.send(&question(id, name, kind)).await?;
    let mut buf = vec![0; MAX_ANSWER];
    let wait = async {
        loop {
            let n = socket.recv(&mut buf).await?;
            if n >= HEADER && buf[..2] == id {
                return Ok::<_, Error>(n);
            }
        }
    };
    let n = tokio::time::timeout(Duration::from_secs(3), wait)
        .await
        .map_err(|_| Error::from(ErrorKind::TimedOut))??;
    buf.truncate(n);
    Ok(buf)
}

#[cfg(target_os = "android")]
async fn ask(name: &str, kind: u16) -> Result<Vec<u8>, String> {
    let name = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || android::query(&name, CLASS_IN, kind))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(target_os = "android")]
mod android {
    use std::ffi::{CStr, c_char, c_int};

    #[link(name = "android")]
    unsafe extern "C" {
        fn android_res_nquery(
            network: u64,
            name: *const c_char,
            class: c_int,
            kind: c_int,
            flags: u32,
        ) -> c_int;
        fn android_res_nresult(fd: c_int, rcode: *mut c_int, answer: *mut u8, len: usize) -> c_int;
    }

    pub fn query(name: &CStr, class: u16, kind: u16) -> Result<Vec<u8>, String> {
        let mut buf = vec![0; super::MAX_ANSWER];
        let mut rcode = 0;
        // SAFETY: name is nul-terminated and outlives the call.
        let fd = unsafe { android_res_nquery(0, name.as_ptr(), class.into(), kind.into(), 0) };
        if fd < 0 {
            return Err(format!("DNS query: errno {}", -fd));
        }
        // SAFETY: fd comes from the query above and is closed by this call, buf holds buf.len() bytes.
        let n = unsafe { android_res_nresult(fd, &mut rcode, buf.as_mut_ptr(), buf.len()) };
        if n < 0 {
            return Err(format!("DNS answer: errno {}", -n));
        }
        buf.truncate(n as usize);
        Ok(buf)
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    fn answer(code: u8, kind: u16, data: &[u8]) -> Vec<u8> {
        let mut p = question([1, 2], "a.radiodns.org", kind);
        p[3] = code;
        p[7] = 1;
        p.extend_from_slice(&[0xc0, 0x0c]);
        p.extend_from_slice(&kind.to_be_bytes());
        p.extend_from_slice(&[0, 1, 0, 0, 0, 9]);
        p.extend_from_slice(&(data.len() as u16).to_be_bytes());
        p.extend_from_slice(data);
        p
    }

    #[test]
    fn a_compressed_name_is_followed() {
        let p = answer(0, CNAME, b"\x03rds\xc0\x0e");
        let (_, at) = record(&p, CNAME).unwrap().unwrap();
        assert_eq!(read_name(&p, at).unwrap().0, "rds.radiodns.org");
        assert_eq!(record(&p, SRV), Ok(None));
    }

    #[test]
    fn an_unknown_name_is_an_answer_and_a_failing_server_is_not() {
        let mut p = question([1, 2], "x.org", CNAME);
        p[3] = NO_SUCH_NAME;
        assert_eq!(record(&p, CNAME), Ok(None));
        p[3] = 2;
        assert_eq!(record(&p, CNAME), Err(Error::Refused(2)));
    }

    #[test]
    fn a_name_that_points_at_itself_ends() {
        let p = answer(0, CNAME, b"\xc0\x20");
        assert_eq!(read_name(&[0xc0, 0x00], 0), None);
        assert!(find_record(&p, CNAME).is_some());
    }
}

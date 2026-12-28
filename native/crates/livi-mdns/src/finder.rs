// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use crate::wire::{CLASS_IN, GROUP, Name, PORT, QTYPE_A, read_name};

const ASK_AGAIN: Duration = Duration::from_millis(250);

pub fn find(host: &str, from: Ipv4Addr, within: Duration) -> io::Result<Ipv4Addr> {
    let name = Name::new(host);
    let socket = UdpSocket::bind((from, 0))?;
    socket.set_read_timeout(Some(ASK_AGAIN))?;
    let deadline = Instant::now() + within;
    let mut packet = [0u8; 1500];
    while Instant::now() < deadline {
        socket.send_to(&question(&name), (GROUP, PORT))?;
        let again = Instant::now() + ASK_AGAIN;
        while Instant::now() < again {
            let Ok((len, _)) = socket.recv_from(&mut packet) else {
                break;
            };
            if let Some(address) = address_in(&packet[..len], &name) {
                return Ok(address);
            }
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn question(name: &Name) -> Vec<u8> {
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    packet.extend_from_slice(name.wire());
    packet.extend_from_slice(&QTYPE_A.to_be_bytes());
    packet.extend_from_slice(&CLASS_IN.to_be_bytes());
    packet
}

fn address_in(packet: &[u8], name: &Name) -> Option<Ipv4Addr> {
    let word = |at: usize| {
        let bytes = packet.get(at..at + 2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    };
    if word(2)? & 0x8000 == 0 {
        return None;
    }
    let mut pos = 12;
    for _ in 0..word(4)? {
        pos = read_name(packet, pos)?.1 + 4;
    }
    for _ in 0..word(6)? {
        let (owner, at) = read_name(packet, pos)?;
        let data = at + 10;
        let len = usize::from(word(at + 8)?);
        if word(at)? == QTYPE_A && name.matches(&owner) {
            let octets: [u8; 4] = packet.get(data..data + len)?.try_into().ok()?;
            return Some(octets.into());
        }
        pos = data + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{build_answer, parse_query};

    #[test]
    fn the_question_is_answered_with_the_address() {
        let (name, address) = (Name::new("livi-link"), Ipv4Addr::new(10, 10, 10, 1));
        let ask = parse_query(&question(&name), &name).unwrap();
        assert!(ask.want_a);
        let answer = build_answer(&name, ask.id, address, true, true, true);
        assert_eq!(address_in(&answer, &name), Some(address));
    }

    #[test]
    fn other_names_questions_and_cut_answers_give_nothing() {
        let (name, address) = (Name::new("livi-link"), Ipv4Addr::new(10, 10, 10, 1));
        let other = build_answer(&Name::new("livi"), 0, address, true, true, false);
        assert_eq!(address_in(&other, &name), None);
        assert_eq!(address_in(&question(&name), &name), None);
        let answer = build_answer(&name, 0, address, true, true, false);
        for len in 0..answer.len() {
            assert_eq!(address_in(&answer[..len], &name), None, "{len}");
        }
    }
}

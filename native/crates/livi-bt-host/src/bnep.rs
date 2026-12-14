// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use crate::hci::Addr;
use crate::sdp;

pub const MTU: u16 = 1691;
pub const FRAME_MAX: usize = 1600;

const GENERAL: u8 = 0x00;
const CONTROL: u8 = 0x01;
const COMPRESSED: u8 = 0x02;
const SOURCE_ONLY: u8 = 0x03;
const DEST_ONLY: u8 = 0x04;
const EXTENSION: u8 = 0x80;

const NOT_UNDERSTOOD: u8 = 0x00;
const SETUP_REQUEST: u8 = 0x01;
const SETUP_RESPONSE: u8 = 0x02;
const FILTER_TYPES: u8 = 0x03;
const FILTER_TYPES_RESPONSE: u8 = 0x04;
const FILTER_MULTICAST: u8 = 0x05;
const FILTER_MULTICAST_RESPONSE: u8 = 0x06;

const SUCCESS: u16 = 0x0000;
const FILTER_UNSUPPORTED: u16 = 0x0001;
const SETUP_WRONG_SERVICE: u16 = 0x0001;

#[derive(Debug, Default, PartialEq)]
pub struct Received {
    pub frame: Option<Vec<u8>>,
    pub replies: Vec<Vec<u8>>,
}

pub fn pack(frame: &[u8]) -> Vec<u8> {
    [&[GENERAL], frame].concat()
}

fn response(kind: u8, code: u16) -> Vec<u8> {
    [&[CONTROL, kind][..], &code.to_be_bytes()].concat()
}

fn control<'a>(data: &'a [u8], replies: &mut Vec<Vec<u8>>) -> Option<&'a [u8]> {
    let (&kind, rest) = data.split_first()?;
    let long = |rest: &'a [u8]| {
        let (len, rest) = rest.split_at_checked(2)?;
        rest.get(usize::from(u16::from_be_bytes([len[0], len[1]]))..)
    };
    match kind {
        SETUP_REQUEST => {
            let (&size, rest) = rest.split_first()?;
            let (wanted, rest) = rest.split_at_checked(usize::from(size))?;
            let code = if serves(wanted) {
                SUCCESS
            } else {
                SETUP_WRONG_SERVICE
            };
            replies.push(response(SETUP_RESPONSE, code));
            rest.get(usize::from(size)..)
        }
        FILTER_TYPES => {
            replies.push(response(FILTER_TYPES_RESPONSE, FILTER_UNSUPPORTED));
            long(rest)
        }
        FILTER_MULTICAST => {
            replies.push(response(FILTER_MULTICAST_RESPONSE, FILTER_UNSUPPORTED));
            long(rest)
        }
        NOT_UNDERSTOOD => rest.get(1..),
        SETUP_RESPONSE | FILTER_TYPES_RESPONSE | FILTER_MULTICAST_RESPONSE => rest.get(2..),
        _ => {
            replies.push(vec![CONTROL, NOT_UNDERSTOOD, kind]);
            None
        }
    }
}

fn serves(uuid: &[u8]) -> bool {
    let full = sdp::NETWORK.uuid;
    match uuid.len() {
        2 => uuid == &full[2..4],
        4 => uuid == &full[..4],
        _ => uuid == full,
    }
}

fn extensions<'a>(mut data: &'a [u8], replies: &mut Vec<Vec<u8>>) -> Option<&'a [u8]> {
    loop {
        let (head, rest) = data.split_at_checked(2)?;
        let (body, rest) = rest.split_at_checked(usize::from(head[1]))?;
        if head[0] & !EXTENSION == 0 {
            let _ = control(body, replies);
        }
        if head[0] & EXTENSION == 0 {
            return Some(rest);
        }
        data = rest;
    }
}

pub fn unpack(packet: &[u8], phone: &Addr, local: &Addr) -> Received {
    let mut received = Received::default();
    let Some((&head, body)) = packet.split_first() else {
        return received;
    };
    let on_air = |addr: &Addr| {
        let mut mac = *addr;
        mac.reverse();
        mac
    };
    let (mut dest, mut source) = (on_air(local), on_air(phone));
    let kind = head & !EXTENSION;
    let body = match kind {
        CONTROL => control(body, &mut received.replies),
        GENERAL => body.split_at_checked(12).map(|(macs, rest)| {
            dest.copy_from_slice(&macs[..6]);
            source.copy_from_slice(&macs[6..]);
            rest
        }),
        COMPRESSED => Some(body),
        SOURCE_ONLY => body.split_at_checked(6).map(|(mac, rest)| {
            source.copy_from_slice(mac);
            rest
        }),
        DEST_ONLY => body.split_at_checked(6).map(|(mac, rest)| {
            dest.copy_from_slice(mac);
            rest
        }),
        _ => None,
    };
    let Some(body) = body else {
        return received;
    };
    if kind == CONTROL {
        if head & EXTENSION != 0 {
            let _ = extensions(body, &mut received.replies);
        }
        return received;
    }
    let Some((protocol, body)) = body.split_at_checked(2) else {
        return received;
    };
    let payload = if head & EXTENSION == 0 {
        Some(body)
    } else {
        extensions(body, &mut received.replies)
    };
    received.frame = payload.map(|p| [&dest, &source, protocol, p].concat());
    received
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: Addr = [6, 5, 4, 3, 2, 1];
    const LOCAL: Addr = [0xf, 0xe, 0xd, 0xc, 0xb, 0xa];

    fn got(packet: &[u8]) -> Received {
        unpack(packet, &PHONE, &LOCAL)
    }

    #[test]
    fn a_phone_asking_for_the_access_point_gets_in() {
        let ask = |service: u8| [CONTROL, SETUP_REQUEST, 2, 0x11, service, 0x11, 0x15];
        assert_eq!(got(&ask(0x16)).replies, [[CONTROL, SETUP_RESPONSE, 0, 0]]);
        assert_eq!(got(&ask(0x17)).replies, [[CONTROL, SETUP_RESPONSE, 0, 1]]);
        let mut long = vec![CONTROL, SETUP_REQUEST, 16];
        long.extend(sdp::full_uuid(0x1116));
        long.extend(sdp::full_uuid(0x1115));
        assert_eq!(got(&long).replies, [[CONTROL, SETUP_RESPONSE, 0, 0]]);
    }

    #[test]
    fn a_frame_gets_back_the_addresses_left_out() {
        let full = [&[10, 11, 12, 13, 14, 15][..], &[1, 2, 3, 4, 5, 6]].concat();
        let rest = [0x08, 0x00, 0x45];
        let frame = [&full[..], &rest].concat();
        for packet in [
            pack(&frame),
            [&[COMPRESSED][..], &rest].concat(),
            [&[SOURCE_ONLY][..], &full[6..], &rest].concat(),
            [&[DEST_ONLY][..], &full[..6], &rest].concat(),
        ] {
            assert_eq!(got(&packet).frame.as_ref(), Some(&frame));
        }
    }

    #[test]
    fn an_extension_is_answered_and_taken_off() {
        let packet = [
            COMPRESSED | EXTENSION,
            0x08,
            0x00,
            0x00,
            3,
            FILTER_TYPES,
            0,
            0,
            0x45,
        ];
        let received = got(&packet);
        assert_eq!(
            received.replies,
            [[CONTROL, FILTER_TYPES_RESPONSE, 0, FILTER_UNSUPPORTED as u8]]
        );
        assert_eq!(received.frame.unwrap()[12..], [0x08, 0x00, 0x45]);
    }

    #[test]
    fn a_cut_packet_brings_nothing() {
        for packet in [
            &[][..],
            &[GENERAL, 1, 2],
            &[COMPRESSED, 8],
            &[COMPRESSED | EXTENSION, 8, 0, 0, 9, 1],
            &[CONTROL, SETUP_REQUEST, 16, 0x11],
        ] {
            assert_eq!(got(packet), Received::default());
        }
        assert_eq!(got(&[CONTROL, 0x44]).replies, [[CONTROL, 0, 0x44]]);
    }
}

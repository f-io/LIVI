// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::ffi::CString;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

use crate::service::{Answers, GROUP};
use crate::wire::PORT;

const HOPS: u32 = 255;
const ANNOUNCEMENTS: u32 = 3;
const WAKE: Duration = Duration::from_secs(1);

pub(crate) fn name_to_index(ifname: &str) -> Option<u32> {
    let name = CString::new(ifname).ok()?;
    // SAFETY: name is a nul-terminated string alive for the call.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    (index != 0).then_some(index)
}

pub struct Responder {
    run: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Responder {
    pub fn start(ifname: &str, service: impl Answers) -> io::Result<Self> {
        let index = name_to_index(ifname).ok_or_else(io::Error::last_os_error)?;
        let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        socket.set_only_v6(true)?;
        socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, PORT)).into())?;
        socket.join_multicast_v6(&GROUP, index)?;
        socket.set_multicast_if_v6(index)?;
        socket.set_multicast_hops_v6(HOPS)?;
        socket.set_read_timeout(Some(WAKE))?;
        let socket: UdpSocket = socket.into();
        Self::serving(
            Kernel(socket),
            vec![SocketAddrV6::new(GROUP, PORT, 0, index)],
            service,
        )
    }

    pub fn on_link<A: Answers>(scope: u32, service: A) -> io::Result<Self> {
        let socket = livi_netstack::SyncDatagram::link_only(PORT, A::GROUPS)?;
        socket.set_read_timeout(Some(WAKE))?;
        Self::serving(
            Link(socket),
            A::GROUPS
                .iter()
                .map(|&group| SocketAddrV6::new(group, PORT, 0, scope))
                .collect(),
            service,
        )
    }

    fn serving(
        socket: impl Wire,
        groups: Vec<SocketAddrV6>,
        service: impl Answers,
    ) -> io::Result<Self> {
        let run = Arc::new(AtomicBool::new(true));
        let thread = std::thread::Builder::new().name("mdns".into()).spawn({
            let run = run.clone();
            move || serve(&socket, &groups, &service, &run)
        })?;
        Ok(Self {
            run,
            thread: Some(thread),
        })
    }
}

trait Wire: Send + 'static {
    fn send(&self, packet: &[u8], to: SocketAddr);
    fn recv(&self, packet: &mut [u8]) -> Option<(usize, SocketAddr)>;
}

struct Kernel(UdpSocket);

impl Wire for Kernel {
    fn send(&self, packet: &[u8], to: SocketAddr) {
        let _ = self.0.send_to(packet, to);
    }

    fn recv(&self, packet: &mut [u8]) -> Option<(usize, SocketAddr)> {
        self.0.recv_from(packet).ok()
    }
}

struct Link(livi_netstack::SyncDatagram);

impl Wire for Link {
    fn send(&self, packet: &[u8], to: SocketAddr) {
        let _ = self.0.send_to(packet, &to);
    }

    fn recv(&self, packet: &mut [u8]) -> Option<(usize, SocketAddr)> {
        self.0.recv_from(packet).ok()
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.run.store(false, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn is_ipv4(ip: IpAddr) -> bool {
    ip.to_canonical().is_ipv4()
}

fn serve(socket: &impl Wire, groups: &[SocketAddrV6], service: &impl Answers, run: &AtomicBool) {
    let mut announced = 0;
    let mut packet = [0u8; 1500];
    while run.load(Ordering::SeqCst) {
        if announced < ANNOUNCEMENTS
            && let Some(records) = service.announcement()
        {
            for &group in groups {
                socket.send(&records, group.into());
            }
            announced += 1;
        }
        let Some((len, from)) = socket.recv(&mut packet) else {
            continue;
        };
        let Some(&group) = groups
            .iter()
            .find(|g| is_ipv4((*g.ip()).into()) == is_ipv4(from.ip()))
        else {
            continue;
        };
        if let SocketAddr::V6(v6) = from
            && livi_netstack::is_link_scope(group.scope_id())
            && v6.scope_id() != group.scope_id()
        {
            continue;
        }
        if let Some((answer, unicast)) = service.answer(&packet[..len], from.port() != PORT) {
            socket.send(&answer, if unicast { from } else { group.into() });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::time::Instant;

    use livi_netstack::host::{Host as Stack, Kind, LinkPort};

    use super::*;
    use crate::service::Host;
    use crate::wire::Name;

    const DONGLE: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const PHONE: [u8; 6] = [2, 0, 0, 0, 0, 2];
    const OURS: [u8; 6] = [2, 0, 0, 0, 0, 3];
    const SERVER: [u8; 4] = [10, 10, 10, 1];
    const ASKER: [u8; 4] = [10, 10, 10, 30];
    const LEASED: [u8; 4] = [10, 10, 10, 25];

    fn udp(from: ([u8; 6], [u8; 4], u16), to: ([u8; 6], [u8; 4], u16), data: &[u8]) -> Vec<u8> {
        let mut ip = vec![0x45, 0];
        ip.extend(((28 + data.len()) as u16).to_be_bytes());
        ip.extend([0, 0, 0, 0, 255, 17, 0, 0]);
        ip.extend(from.1);
        ip.extend(to.1);
        let sum: u32 = ip
            .chunks(2)
            .map(|b| u32::from(u16::from_be_bytes([b[0], b[1]])))
            .sum();
        let sum = !((sum & 0xffff) + (sum >> 16)) as u16;
        ip[10..12].copy_from_slice(&sum.to_be_bytes());
        let mut out = [to.0, from.0].concat();
        out.extend([8, 0]);
        out.extend(ip);
        out.extend(from.2.to_be_bytes());
        out.extend(to.2.to_be_bytes());
        out.extend(((8 + data.len()) as u16).to_be_bytes());
        out.extend([0, 0]);
        out.extend(data);
        out
    }

    fn dhcp(asked: &[u8]) -> Vec<u8> {
        let ack = asked[240..].windows(3).any(|o| o == [53, 1, 3]);
        let mut out = asked[..240].to_vec();
        out[0] = 2;
        out[16..20].copy_from_slice(&LEASED);
        out.extend([53, 1, if ack { 5 } else { 2 }, 54, 4]);
        out.extend(SERVER);
        out.extend([1, 4, 255, 255, 255, 0, 51, 4, 0, 0, 14, 16, 255]);
        udp((DONGLE, SERVER, 67), (OURS, [255; 4], 68), &out)
    }

    fn arp(asked: &[u8]) -> Vec<u8> {
        let mut out = [&OURS[..], &PHONE[..], &asked[12..20], &[0, 2]].concat();
        out.extend(PHONE);
        out.extend(&asked[38..42]);
        out.extend(&asked[22..32]);
        out
    }

    fn answered(link: &LinkPort, from: u16, leased: &AtomicBool) -> Option<Vec<u8>> {
        let mut ask = vec![0, 7, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        ask.extend(Name::new("livi").0);
        ask.extend([0, 1, 0, 1]);
        let group = ([1, 0, 0x5e, 0, 0, 0xfb], [224, 0, 0, 251], PORT);
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            if leased.load(Ordering::SeqCst) {
                link.deliver_all([udp((PHONE, ASKER, from), group, &ask)]);
            }
            for frame in link.next_all(Duration::from_millis(200)) {
                match (&frame[12..14], frame.get(36..38)) {
                    ([8, 6], _) if frame[38..42] == ASKER => link.deliver_all([arp(&frame)]),
                    ([8, 0], Some([0, 67])) => link.deliver_all([dhcp(&frame[42..])]),
                    ([8, 0], Some(to)) if to == from.to_be_bytes() => {
                        return Some(frame[30..].to_vec());
                    }
                    _ => {}
                }
            }
        }
        None
    }

    #[test]
    fn a_phone_finds_the_host_over_ipv4() {
        let stack = Stack::start().unwrap();
        livi_netstack::client::set(stack.connector());
        let leased = Arc::new(AtomicBool::new(false));
        let told = leased.clone();
        let lease = move |l: Option<_>| told.store(l.is_some(), Ordering::SeqCst);
        let link = stack.add_link(OURS, Kind::Network(Box::new(lease)));
        let host = Host::new("livi", || Some(Ipv4Addr::from(LEASED)), link.address());
        let _page = Responder::on_link(link.scope(), host).unwrap();

        let direct = answered(&link, 40000, &leased).expect("an answer to the asker");
        assert!(direct.starts_with(&ASKER) && direct.ends_with(&LEASED));
        let shared = answered(&link, PORT, &leased).expect("an answer to the group");
        assert!(shared.starts_with(&[224, 0, 0, 251]));
        assert!(shared.windows(4).any(|w| w == LEASED));
    }
}

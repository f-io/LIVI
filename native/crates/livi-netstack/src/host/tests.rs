// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{Read, Write};
use std::net::{SocketAddr, SocketAddrV6};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Host, Kind, LinkPort};
use crate::{Datagram, Listener, client};

const WAIT: Duration = Duration::from_secs(5);

fn cable(a: Arc<LinkPort>, b: Arc<LinkPort>) {
    for (from, to) in [(a.clone(), b.clone()), (b, a)] {
        std::thread::spawn(move || {
            loop {
                to.deliver_all(from.next_all(Duration::from_millis(100)));
                if Arc::strong_count(&from) == 1 {
                    return;
                }
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reaches_listeners_over_the_cable() {
    let ours = Host::start().unwrap();
    let phone = Host::start().unwrap();
    let our_link = Arc::new(ours.add_link([0x02, 0, 0, 0, 0, 1], Kind::Phone));
    let phone_link = Arc::new(phone.add_link([0x02, 0, 0, 0, 0, 2], Kind::Phone));
    let our_at = our_link.address();
    let our_scope_on_phone = phone_link.scope();
    let our_scope = our_link.scope();
    cable(our_link, phone_link);
    client::set(ours.connector());

    let listener = Listener::bind_any().unwrap();
    let port = listener.port();
    let phone_side = phone.connector();
    let dial = tokio::task::spawn_blocking(move || {
        let to = SocketAddr::V6(SocketAddrV6::new(our_at, port, 0, our_scope_on_phone));
        let (fd, _) = client::connect_tcp_with(&phone_side, to, WAIT).unwrap();
        let mut s = UnixStream::from(fd);
        s.write_all(b"hello over usb").unwrap();
        let mut back = [0u8; 4];
        s.read_exact(&mut back).unwrap();
        back
    });
    let (mut stream, peer) = tokio::time::timeout(WAIT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(stream, crate::Stream::Link { .. }));
    assert!(crate::on_phone_link(&peer));
    let SocketAddr::V6(peer6) = peer else {
        panic!("{peer}")
    };
    assert_eq!(peer6.scope_id(), our_scope);
    let mut got = [0u8; 14];
    stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"hello over usb");
    stream.write_all(b"pong").await.unwrap();
    assert_eq!(&dial.await.unwrap(), b"pong");

    let ours_udp = Datagram::bind_any(0).unwrap();
    let udp_port = ours_udp.port();
    let phone_udp = client::bind_udp_with(&phone.connector(), 40000, &[]).unwrap();
    let to = SocketAddr::V6(SocketAddrV6::new(our_at, udp_port, 0, our_scope_on_phone));
    client::send_to(phone_udp.as_fd(), b"tick", &to).unwrap();
    let mut buf = [0u8; 16];
    let (n, from) = tokio::time::timeout(WAIT, ours_udp.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[..n], b"tick");
    assert!(crate::on_link(&from));
    ours_udp.send_to(b"tock", from).await.unwrap();
    let fd = phone_udp.as_fd().try_clone_to_owned().unwrap();
    let back = tokio::task::spawn_blocking(move || {
        crate::fdpass::wait(&[fd.as_fd()], Some(WAIT)).unwrap();
        let mut buf = [0u8; 16];
        let (n, _) = client::recv_from(fd.as_fd(), &mut buf).unwrap();
        buf[..n].to_vec()
    });
    assert_eq!(back.await.unwrap(), b"tock");
}

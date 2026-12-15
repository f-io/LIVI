// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "android")]
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixStream;
use tokio::time::sleep;

pub(crate) const NAME: &str = "livi";
#[cfg(target_os = "linux")]
const PORT: u16 = 80;
#[cfg(target_os = "android")]
const PORTS: [u16; 2] = [80, 8080];
const LOOK: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const REFUSED: Duration = Duration::from_secs(30);

pub struct Facing {
    pub iface: String,
    pub address: Ipv4Addr,
}

pub fn start(page: PathBuf, phones: fn() -> Option<Facing>) {
    let named = page.clone();
    let _ = std::thread::Builder::new()
        .name("mdns".into())
        .spawn(move || {
            livi_mdns::daemon::serve(NAME, || {
                facing(&named, phones)
                    .map(|f| f.iface)
                    .into_iter()
                    .collect()
            })
        });
    let _ = std::thread::Builder::new()
        .name("web".into())
        .spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(serve(&page, phones)),
                Err(e) => eprintln!("[web] runtime: {e}"),
            }
        });
}

fn facing(page: &Path, phones: fn() -> Option<Facing>) -> Option<Facing> {
    page.exists().then(phones).flatten()
}

#[cfg(target_os = "linux")]
async fn serve(page: &Path, phones: fn() -> Option<Facing>) {
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    let mut refused = false;
    loop {
        let Some(Facing { address, .. }) = facing(page, phones) else {
            sleep(LOOK).await;
            continue;
        };
        let listener = match TcpListener::bind((address, PORT)).await {
            Ok(listener) => listener,
            Err(e) => {
                if !refused {
                    eprintln!("[web] cannot listen on {address}:{PORT}: {e}");
                }
                refused = true;
                sleep(REFUSED).await;
                continue;
            }
        };
        refused = false;
        println!("[web] http://{NAME}.local at {address}:{PORT}");
        while facing(page, phones).is_some_and(|f| f.address == address) {
            match timeout(LOOK, listener.accept()).await {
                Ok(Ok((phone, _))) => {
                    tokio::spawn(pass(phone, page.to_path_buf()));
                }
                Ok(Err(_)) => sleep(LOOK).await,
                Err(_) => {}
            }
        }
    }
}

#[cfg(target_os = "android")]
pub fn phones() -> Option<Facing> {
    if let Some(ap) = crate::wireless::granted() {
        let address = livi_helper_stack::net::ipv4_of(&ap.iface)?;
        return Some(Facing {
            iface: ap.iface,
            address,
        });
    }
    livi_link_host::link::ipv4().map(|address| Facing {
        iface: String::new(),
        address,
    })
}

#[cfg(target_os = "android")]
fn link_local(facing: &Facing) -> Option<IpAddr> {
    let address = if facing.iface.is_empty() {
        livi_link_host::link::address()
    } else {
        livi_helper_stack::net::wlan_link_local(&facing.iface)
    };
    address?.parse().ok()
}

#[cfg(target_os = "android")]
async fn serve(page: &Path, phones: fn() -> Option<Facing>) {
    let bound = |port| livi_netstack::Listener::bind(port).ok();
    let Some(listener) = PORTS.into_iter().find_map(bound) else {
        eprintln!("[web] ports {PORTS:?} are taken");
        return;
    };
    println!("[web] http://{NAME}.local at port {}", listener.port());
    loop {
        let Ok((phone, _)) = listener.accept().await else {
            sleep(LOOK).await;
            continue;
        };
        let Ok(at) = phone.local_addr().map(|a| a.ip().to_canonical()) else {
            continue;
        };
        if facing(page, phones).is_some_and(|f| at == f.address || link_local(&f) == Some(at)) {
            tokio::spawn(pass(phone, page.to_path_buf()));
        }
    }
}

async fn pass(mut phone: impl AsyncRead + AsyncWrite + Unpin, page: PathBuf) {
    if let Ok(mut core) = UnixStream::connect(page).await {
        let _ = tokio::io::copy_bidirectional(&mut phone, &mut core).await;
    }
}

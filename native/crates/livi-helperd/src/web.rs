// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::time::{sleep, timeout};

const NAME: &str = "livi";
const PORT: u16 = 80;
const LOOK: Duration = Duration::from_secs(2);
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

async fn serve(page: &Path, phones: fn() -> Option<Facing>) {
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

async fn pass(mut phone: TcpStream, page: PathBuf) {
    if let Ok(mut core) = UnixStream::connect(page).await {
        let _ = tokio::io::copy_bidirectional(&mut phone, &mut core).await;
    }
}

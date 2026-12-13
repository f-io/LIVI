// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub fn run(args: Vec<String>) -> i32 {
    crate::exit_rc(livid_main(&args))
}

use std::net::Ipv4Addr;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use livi_base::run::{DHCP_LEASES, GATEWAY};
use livi_net::dhcp::{self, Router, Server};

const REMINDED: Duration = Duration::from_secs(90);

fn router() -> Option<Router> {
    let told = std::fs::metadata(GATEWAY).ok()?.modified().ok()?;
    if told.elapsed().is_ok_and(|age| age > REMINDED) {
        return None;
    }
    Router::of_line(&std::fs::read_to_string(GATEWAY).ok()?)
}

fn livid_main(args: &[String]) -> ExitCode {
    let iface = args.first().cloned().unwrap_or_else(|| "usb0".into());
    let server_ip: Ipv4Addr = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(Ipv4Addr::new(10, 10, 10, 1));
    let pool_start: u8 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(*dhcp::POOL.start());
    let pool_end: u8 = args
        .get(3)
        .and_then(|s| s.parse().ok())
        .unwrap_or(*dhcp::POOL.end());
    let hostname: String = args.get(4).cloned().unwrap_or_else(|| "livi-link".into());

    eprintln!(
        "[livi-netd] iface={iface} server={server_ip} pool=10.10.10.{pool_start}..{pool_end} host={hostname}.local"
    );

    let iface_c = iface.clone();
    thread::spawn(move || {
        let server = Server {
            iface: &iface_c,
            address: server_ip,
            pool: pool_start..=pool_end,
            store: std::path::Path::new(DHCP_LEASES),
            router: &router,
            on_new: &|| {
                crate::config::run(vec!["save".into()]);
            },
        };
        if let Err(e) = server.serve() {
            eprintln!("[livi-netd] dhcp: {e}");
        }
    });

    livi_mdns::daemon::run(&[hostname, iface])
}

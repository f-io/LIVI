// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub fn run(args: Vec<String>) -> i32 {
    crate::exit_rc(livid_main(&args))
}

use std::net::Ipv4Addr;
use std::process::ExitCode;
use std::sync::Mutex;
use std::thread;
use std::time::SystemTime;

use livi_net::dhcp::Options;

/// Optional DHCP extras (router, DNS) for phones on the Link's Wi-Fi, e.g. so they can use the host's internet.
/// Restored from the config partition at boot like the other settings; read again whenever the file changes.
pub const NET_CONF: &str = "/tmp/livi/net.conf";

struct NetConf {
    path: &'static str,
    cached: Mutex<Option<((SystemTime, u64), Options)>>,
}

impl Default for NetConf {
    fn default() -> Self {
        Self {
            path: NET_CONF,
            cached: Mutex::new(None),
        }
    }
}

impl NetConf {
    fn options(&self, server: Ipv4Addr) -> Options {
        let Ok(meta) = std::fs::metadata(self.path) else {
            return Options::default();
        };
        // A file this daemon would not parse anyway is never read into memory.
        if !meta.is_file() || meta.len() > livi_net::dhcp::MAX_CONF as u64 {
            return Options::default();
        }
        let Ok(modified) = meta.modified() else {
            return Options::default();
        };
        let stamp = (modified, meta.len());
        let mut cached = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((seen, opts)) = cached.as_ref()
            && *seen == stamp
        {
            return opts.clone();
        }
        let opts = std::fs::read_to_string(self.path)
            .map(|t| Options::parse(&t, server))
            .unwrap_or_default();
        eprintln!(
            "[livi-netd] net.conf: router {:?}, dns {:?}",
            opts.router, opts.dns
        );
        *cached = Some((stamp, opts.clone()));
        opts
    }
}

fn livid_main(args: &[String]) -> ExitCode {
    let iface = args.first().cloned().unwrap_or_else(|| "usb0".into());
    let server_ip: Ipv4Addr = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(Ipv4Addr::new(10, 10, 10, 1));
    let pool_start: u8 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let pool_end: u8 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(199);
    let hostname: String = args.get(4).cloned().unwrap_or_else(|| "livi-link".into());

    eprintln!(
        "[livi-netd] iface={iface} server={server_ip} pool=10.10.10.{pool_start}..{pool_end} host={hostname}.local"
    );

    let iface_c = iface.clone();
    thread::spawn(move || {
        let conf = NetConf::default();
        let options = move || conf.options(server_ip);
        if let Err(e) =
            livi_net::dhcp::serve_with(&iface_c, server_ip, pool_start, pool_end, &options)
        {
            eprintln!("[livi-netd] dhcp: {e}");
        }
    });

    livi_mdns::daemon::run(&[hostname, iface])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_file_and_ignores_oversized_ones() {
        let dir = std::env::temp_dir().join(format!("netd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path: &'static str = Box::leak(
            dir.join("net.conf")
                .to_string_lossy()
                .into_owned()
                .into_boxed_str(),
        );
        let conf = NetConf {
            path,
            cached: Mutex::new(None),
        };
        let server = Ipv4Addr::new(10, 10, 10, 1);
        assert_eq!(
            conf.options(server),
            Options::default(),
            "no file: plain replies"
        );
        std::fs::write(path, "router=10.10.10.100\ndns=1.1.1.1\n").unwrap();
        assert_eq!(
            conf.options(server).router,
            Some(Ipv4Addr::new(10, 10, 10, 100))
        );
        std::fs::write(path, "router=10.10.10.150\n").unwrap();
        assert_eq!(
            conf.options(server).router,
            Some(Ipv4Addr::new(10, 10, 10, 150)),
            "a rewrite of another length is picked up"
        );
        std::fs::write(path, "x".repeat(livi_net::dhcp::MAX_CONF + 1)).unwrap();
        assert_eq!(conf.options(server), Options::default());
        std::fs::remove_file(path).unwrap();
        assert_eq!(
            conf.options(server),
            Options::default(),
            "file removed: plain replies again"
        );
    }
}

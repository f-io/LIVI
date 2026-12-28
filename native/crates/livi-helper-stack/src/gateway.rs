// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use livi_net::dhcp::{POOL, Router, Server};

mod relay;

const POLL: Duration = Duration::from_secs(2);
const RESOLV: [&str; 2] = ["/run/systemd/resolve/resolv.conf", "/etc/resolv.conf"];

#[derive(Clone, Copy)]
pub struct Table {
    name: &'static str,
    former: &'static str,
    routes: &'static str,
    ipv6: bool,
}

pub const WIFI: Table = Table {
    name: "livi_gateway",
    former: "/run/livi-gateway",
    routes: "5277",
    ipv6: true,
};
pub const BLUETOOTH: Table = Table {
    name: "livi_pan",
    former: "/run/livi-pan",
    routes: "5278",
    ipv6: false,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shares {
    pub ethernet: bool,
    pub wifi: Option<String>,
}

impl Shares {
    pub fn any(&self) -> bool {
        self.ethernet || self.wifi.is_some()
    }

    fn allow(&self, iface: &str) -> bool {
        self.wifi.as_deref() == Some(iface) || (self.ethernet && livi_net::wired(iface))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phones {
    pub iface: String,
    pub address: Ipv4Addr,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Detour {
    v4: Option<Ipv4Addr>,
    v6: Option<Ipv6Addr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Uplink {
    iface: String,
    detour: Detour,
    dns: Vec<Ipv4Addr>,
    dns6: Vec<Ipv6Addr>,
}

fn default_routes(table: &str) -> Vec<(&str, Ipv4Addr)> {
    let mut found: Vec<_> = table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let hex = |i: usize| u32::from_str_radix(f.get(i)?, 16).ok();
            let up = hex(3)? & 1 != 0;
            let metric = f.get(6)?.parse::<u32>().ok()?;
            (hex(1)? == 0 && hex(7)? == 0 && up).then_some((
                metric,
                *f.first()?,
                Ipv4Addr::from(hex(2)?.swap_bytes()),
            ))
        })
        .collect();
    found.sort_by_key(|(metric, ..)| *metric);
    found
        .into_iter()
        .map(|(_, iface, via)| (iface, via))
        .collect()
}

fn way_out(
    table: &str,
    shares: &Shares,
    phones: &Phones,
    router: impl Fn(&str) -> Option<Ipv4Addr>,
) -> Option<(String, Option<Ipv4Addr>)> {
    let routes = default_routes(table);
    let at = routes
        .iter()
        .position(|(iface, _)| *iface != phones.iface && shares.allow(iface));
    match at {
        Some(0) => Some((routes[0].0.to_string(), None)),
        Some(at) => Some((routes[at].0.to_string(), Some(routes[at].1))),
        None => {
            let wifi = shares.wifi.clone().filter(|w| *w != phones.iface)?;
            let router = router(&wifi)?;
            Some((wifi, Some(router)))
        }
    }
}

fn router_in(options: &str) -> Option<Ipv4Addr> {
    options.split(['\n', '|']).find_map(|option| {
        let (key, value) = option.split_once('=')?;
        (key.trim() == "routers").then_some(())?;
        value.split_whitespace().next()?.parse().ok()
    })
}

fn own_network(table: &str, phones: &Phones, uplink: &str) -> bool {
    table.lines().skip(1).any(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let hex = |i: usize| {
            f.get(i)
                .and_then(|v| u32::from_str_radix(v, 16).ok())
                .map(u32::swap_bytes)
        };
        let (Some(net), Some(mask)) = (hex(1), hex(7)) else {
            return false;
        };
        f.first() == Some(&uplink) && mask != 0 && {
            let common = mask & 0xffff_ff00;
            u32::from(phones.address) & common == net & common
        }
    })
}

fn servers<'a>(addresses: impl Iterator<Item = &'a str>) -> (Vec<Ipv4Addr>, Vec<Ipv6Addr>) {
    let (mut v4, mut v6) = (Vec::new(), Vec::new());
    for address in addresses {
        if let Ok(ip) = address.parse::<Ipv4Addr>() {
            if !ip.is_loopback() && !v4.contains(&ip) {
                v4.push(ip);
            }
        } else if let Ok(ip) = address.parse::<Ipv6Addr>()
            && !ip.is_loopback()
            && !ip.is_unicast_link_local()
            && !v6.contains(&ip)
        {
            v6.push(ip);
        }
    }
    (v4, v6)
}

fn in_resolv_conf(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|l| {
        l.trim()
            .strip_prefix("nameserver")?
            .split_whitespace()
            .next()
    })
}

fn nm(fields: &str, iface: &str) -> String {
    Command::new(livi_base::sys::tool("nmcli"))
        .args(["-g", fields, "-e", "no", "device", "show", iface])
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn uplink_servers(iface: &str) -> (Vec<Ipv4Addr>, Vec<Ipv6Addr>) {
    let named = nm("IP4.DNS,IP6.DNS", iface);
    let found = servers(named.split(['\n', '|']).map(str::trim));
    if !found.0.is_empty() {
        return found;
    }
    RESOLV
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| servers(in_resolv_conf(&text)))
        .find(|(v4, _)| !v4.is_empty())
        .unwrap_or_default()
}

fn rules(table: &str, phones: &Phones, uplink: &str) -> String {
    let (ap, [a, b, c, _]) = (&phones.iface, phones.address.octets());
    format!(
        "table inet {table}\n\
         delete table inet {table}\n\
         table inet {table} {{\n\
         chain forward {{\n\
         type filter hook forward priority filter; policy accept;\n\
         iifname \"{ap}\" oifname \"{uplink}\" accept\n\
         iifname \"{uplink}\" oifname \"{ap}\" ct state established,related accept\n\
         iifname \"{ap}\" drop\n\
         oifname \"{ap}\" drop\n\
         }}\n\
         chain postrouting {{\n\
         type nat hook postrouting priority srcnat; policy accept;\n\
         ip saddr {a}.{b}.{c}.0/24 oifname \"{uplink}\" masquerade\n\
         }}\n\
         }}\n"
    )
}

fn nft(script: &str) -> Result<(), String> {
    let mut child = Command::new(livi_base::sys::tool("nft"))
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("nft: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("nft: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("nft: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "nft: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

fn forwarding(iface: &str) -> String {
    format!("/proc/sys/net/ipv4/conf/{iface}/forwarding")
}

impl Table {
    fn switch(self, path: &str, value: &str) -> std::io::Result<()> {
        let before = std::fs::read_to_string(path)?;
        if before.trim() == value {
            return Ok(());
        }
        let noted = std::fs::read_to_string(self.former).unwrap_or_default();
        if !noted.lines().any(|l| l.starts_with(&format!("{path} "))) {
            std::fs::write(self.former, format!("{noted}{path} {}\n", before.trim()))?;
        }
        std::fs::write(path, value)
    }

    fn open(self, phones: &Phones, uplink: &Uplink) -> Result<(), String> {
        let Uplink {
            iface: uplink,
            detour,
            ..
        } = uplink;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.former)
            .map_err(|e| format!("{}: {e}", self.former))?;
        nft(&rules(self.name, phones, uplink))?;
        self.lead(&phones.iface, uplink, detour)?;
        for iface in [&phones.iface, uplink] {
            let path = forwarding(iface);
            self.switch(&path, "1")
                .map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(())
    }

    fn lead(self, phones: &str, uplink: &str, detour: &Detour) -> Result<(), String> {
        self.forget_routes();
        let ways = [
            ("-4", detour.v4.map(IpAddr::from)),
            ("-6", detour.v6.map(IpAddr::from)),
        ];
        for (family, router) in ways {
            let Some(router) = router else { continue };
            let via = router.to_string();
            let mut route = vec![family, "route", "replace", "default", "dev", uplink];
            if !router.is_unspecified() {
                route.extend(["via", &via, "onlink"]);
            }
            route.extend(["table", self.routes]);
            let rule = [
                family,
                "rule",
                "add",
                "iif",
                phones,
                "lookup",
                self.routes,
                "priority",
                self.routes,
            ];
            if !relay::ip(&route) || !relay::ip(&rule) {
                return Err(format!("no route for the phones over {uplink}"));
            }
        }
        let path = format!("/proc/sys/net/ipv4/conf/{uplink}/rp_filter");
        if detour.v4.is_some() && std::fs::read_to_string(&path).is_ok_and(|v| v.trim() == "1") {
            self.switch(&path, "2")
                .map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(())
    }

    fn forget_routes(self) {
        for family in ["-4", "-6"] {
            relay::ip(&[family, "rule", "del", "lookup", self.routes]);
            relay::ip(&[family, "route", "flush", "table", self.routes]);
        }
    }

    fn holds(self, uplink: &str) -> bool {
        Path::new(self.former).exists()
            && std::fs::read_to_string(forwarding(uplink)).is_ok_and(|v| v.trim() == "1")
    }

    pub fn clear(self) {
        let _ = nft(&format!("delete table inet {}\n", self.name));
        if Path::new(self.former).exists() {
            self.forget_routes();
        }
        let noted = std::fs::read_to_string(self.former).unwrap_or_default();
        for line in noted.lines().rev() {
            if let Some((path, value)) = line.split_once(' ') {
                let _ = std::fs::write(path, value);
            }
        }
        let _ = std::fs::remove_file(self.former);
    }
}

struct Open {
    phones: Phones,
    uplink: Uplink,
    _relay: Option<relay::Relay>,
}

pub struct Gateway {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Gateway {
    pub fn start(
        table: Table,
        phones: impl Fn() -> Option<Phones> + Send + 'static,
        shares: impl FnMut() -> Shares + Send + 'static,
        tell: impl FnMut(Option<Router>) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("gateway".into())
            .spawn(move || follow(&stopped, table, phones, shares, tell))
            .inspect_err(|e| eprintln!("[gateway] {e}"))
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn seen(shares: &Shares, phones: Option<&Phones>) -> String {
    let files = ["/proc/net/route", "/proc/net/if_inet6"]
        .iter()
        .chain(&RESOLV)
        .map(|path| std::fs::read_to_string(path).unwrap_or_default());
    format!(
        "{shares:?}{phones:?}{:?}{}",
        relay::ways_out(),
        files.collect::<String>()
    )
}

fn find(shares: &Shares, phones: &Phones) -> Option<Uplink> {
    let table = std::fs::read_to_string("/proc/net/route").ok()?;
    let asked = |iface: &str| router_in(&nm("DHCP4.OPTION", iface));
    let Some((iface, v4)) = way_out(&table, shares, phones, asked) else {
        eprintln!("[gateway] nothing that is shared leads to the internet");
        return None;
    };
    let iface = iface.as_str();
    if own_network(&table, phones, iface) {
        eprintln!(
            "[gateway] {iface} uses the same addresses as the access point, it is not shared"
        );
        return None;
    }
    let (dns, dns6) = uplink_servers(iface);
    if dns.is_empty() {
        eprintln!("[gateway] {iface} names no DNS server yet");
        return None;
    }
    Some(Uplink {
        iface: iface.to_string(),
        detour: Detour {
            v4,
            v6: relay::detour(iface),
        },
        dns,
        dns6,
    })
}

fn share(table: Table, phones: Phones, uplink: Uplink) -> Option<Open> {
    if let Err(e) = table.open(&phones, &uplink) {
        eprintln!("[gateway] {} is not shared: {e}", uplink.iface);
        table.clear();
        return None;
    }
    let relay = table
        .ipv6
        .then(|| relay::Relay::start(&phones.iface, &uplink.iface, &uplink.dns6))
        .flatten();
    println!(
        "[gateway] {} is shared with {}, DNS {:?}{}",
        uplink.iface,
        phones.iface,
        uplink.dns,
        if relay.is_some() { ", IPv6" } else { "" }
    );
    Some(Open {
        phones,
        uplink,
        _relay: relay,
    })
}

fn follow(
    stop: &AtomicBool,
    table: Table,
    phones: impl Fn() -> Option<Phones>,
    mut shares: impl FnMut() -> Shares,
    mut tell: impl FnMut(Option<Router>),
) {
    let mut opened: Option<Open> = None;
    let mut last = String::new();
    while !stop.load(Ordering::SeqCst) {
        let wanted = shares();
        let here = wanted.any().then(&phones).flatten();
        let now = if wanted.any() {
            seen(&wanted, here.as_ref())
        } else {
            String::new()
        };
        let lost = opened
            .as_ref()
            .is_some_and(|o| !table.holds(&o.uplink.iface));
        if now != last || lost {
            last = now;
            let found = here
                .as_ref()
                .and_then(|p| Some((p.clone(), find(&wanted, p)?)));
            let same = match (&opened, &found) {
                (Some(o), Some((p, u))) => {
                    o.phones == *p
                        && o.uplink == *u
                        && o._relay.as_ref().map(|r| r.prefix())
                            == table.ipv6.then(|| relay::prefix(&u.iface)).flatten()
                }
                (None, None) => true,
                _ => false,
            };
            if lost || !same {
                if let Some(open) = opened.take() {
                    println!("[gateway] {} is no longer shared", open.uplink.iface);
                    drop(open);
                    table.clear();
                }
                opened = found.and_then(|(p, u)| share(table, p, u));
            }
        }
        tell(opened.as_ref().map(|o| Router {
            address: o.phones.address,
            dns: o.uplink.dns.clone(),
        }));
        std::thread::park_timeout(POLL);
    }
    if opened.take().is_some() {
        table.clear();
    }
    tell(None);
}

pub fn serve(
    table: Table,
    phones: Phones,
    leases: PathBuf,
    shares: impl FnMut() -> Shares + Send + 'static,
) -> Gateway {
    let router: Arc<Mutex<Option<Router>>> = Arc::default();
    let told = router.clone();
    let Phones { iface, address } = phones.clone();
    let gateway = Gateway::start(
        table,
        move || Some(phones.clone()),
        shares,
        move |now| *told.lock().unwrap_or_else(PoisonError::into_inner) = now,
    );
    std::thread::spawn(move || {
        loop {
            let server = Server {
                iface: &iface,
                address,
                pool: POOL,
                store: &leases,
                router: &|| {
                    router
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                },
                on_new: &|| {},
            };
            if let Err(e) = server.serve() {
                eprintln!("[gateway] dhcp on {iface}: {e}");
            }
            std::thread::sleep(POLL);
        }
    });
    gateway
}

pub fn shares_in(path: impl AsRef<Path> + Send + 'static) -> impl FnMut() -> Shares + Send {
    let mut read = None;
    let mut shares = Shares::default();
    move || {
        let changed = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if changed != read {
            read = changed;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if let Ok(config) = serde_json::from_str(&text) {
                shares = shares_of(&config);
            }
        }
        shares.clone()
    }
}

fn shares_of(config: &serde_json::Value) -> Shares {
    let on = |key: &str| config[key].as_bool() == Some(true);
    Shares {
        ethernet: on("ethernetShared"),
        wifi: config["wifiClientInterface"]
            .as_str()
            .filter(|i| !i.is_empty() && on("wifiClientShared") && on("wifiClientEnabled"))
            .map(String::from),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &str = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
wlan1\t00000000\t0114A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
wlan0\t00000A0A\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0
";

    fn phones() -> Phones {
        Phones {
            iface: "wlan0".into(),
            address: Ipv4Addr::new(10, 10, 0, 1),
        }
    }

    #[test]
    fn the_way_out_is_the_default_route_the_host_prefers() {
        let first = |table: &str| {
            default_routes(table)
                .first()
                .map(|(iface, _)| iface.to_string())
        };
        assert_eq!(first(ROUTES).as_deref(), Some("eth0"));
        let cellular =
            format!("{ROUTES}wwan0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\t0\t0\t0\n");
        assert_eq!(first(&cellular).as_deref(), Some("wwan0"));
        let local: String = ROUTES
            .lines()
            .filter(|l| !l.contains("\t0003\t"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(first(&local), None);
    }

    #[test]
    fn the_shared_wifi_leads_out_even_when_the_host_goes_another_way() {
        let wifi = Shares {
            ethernet: false,
            wifi: Some("wlan1".into()),
        };
        let router = Ipv4Addr::new(192, 168, 20, 1);
        let shared = |table: &str, router| way_out(table, &wifi, &phones(), |_| router);
        assert_eq!(shared(ROUTES, None), Some(("wlan1".into(), Some(router))));
        let alone = ROUTES.replace("eth0\t00000000", "eth0\t0002A8C0");
        assert_eq!(shared(&alone, None), Some(("wlan1".into(), None)));
        let unlisted = ROUTES.replace("wlan1", "wlan2");
        assert_eq!(
            shared(&unlisted, Some(router)),
            Some(("wlan1".into(), Some(router)))
        );
        assert_eq!(shared(&unlisted, None), None);
    }

    #[test]
    fn the_lease_names_the_router() {
        let lease = "requested_routers = 1 | ip_address = 10.0.0.9 | routers = 10.0.0.1 10.0.0.2";
        assert_eq!(router_in(lease), Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(router_in("requested_routers = 1"), None);
    }

    #[test]
    fn an_uplink_with_the_phones_addresses_is_told_apart() {
        assert!(!own_network(ROUTES, &phones(), "eth0"));
        for (net, mask) in [("00000A0A", "00FFFFFF"), ("0000000A", "000000FF")] {
            let taken =
                format!("{ROUTES}eth0\t{net}\t00000000\t0001\t0\t0\t100\t{mask}\t0\t0\t0\n");
            assert!(own_network(&taken, &phones(), "eth0"), "{net}");
        }
    }

    #[test]
    fn only_servers_a_phone_can_reach_are_handed_on() {
        let text = "# by systemd\nsearch lan\nnameserver 127.0.0.53\nnameserver 192.168.1.1\n\
                    nameserver fe80::1%eth0\nnameserver fe80::2\nnameserver 2001:db8::53\n\
                    nameserver 192.168.1.1\n";
        let (v4, v6) = servers(in_resolv_conf(text));
        assert_eq!(v4, [Ipv4Addr::new(192, 168, 1, 1)]);
        assert_eq!(v6, ["2001:db8::53".parse::<Ipv6Addr>().unwrap()]);
    }

    #[test]
    fn the_shares_follow_the_settings() {
        let mut config = serde_json::json!({
            "ethernetShared": true,
            "wifiClientShared": true,
            "wifiClientEnabled": true,
            "wifiClientInterface": "wlan1",
        });
        let both = shares_of(&config);
        assert!(both.ethernet && both.allow("wlan1") && !both.allow("wlan0"));
        config["wifiClientEnabled"] = false.into();
        assert_eq!(shares_of(&config).wifi, None);
        assert!(!shares_of(&serde_json::json!({})).any());
    }

    #[test]
    fn the_phones_reach_the_uplink_and_only_answers_come_back() {
        let text = rules(WIFI.name, &phones(), "eth0");
        for line in [
            "iifname \"wlan0\" oifname \"eth0\" accept",
            "iifname \"eth0\" oifname \"wlan0\" ct state established,related accept",
            "oifname \"wlan0\" drop",
            "ip saddr 10.10.0.0/24 oifname \"eth0\" masquerade",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}");
        }
    }
}

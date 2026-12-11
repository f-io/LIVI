// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

pub mod ap_config;
pub mod band;
mod error;
#[cfg(unix)]
pub mod hostapd;
pub mod radio;
pub mod security;

pub use band::{Band, Channel};
pub use error::Error;
pub use radio::{BandOffer, Radio, radio};
pub use security::Security;

#[cfg(not(target_os = "linux"))]
pub fn listing() -> Result<String, Error> {
    Err(Error::NeedsLinux)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApState {
    pub ssid: String,
    pub channel: Channel,
    pub width: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnAir {
    pub ssid: String,
    pub channel: Channel,
    pub security: Security,
}

#[cfg(not(target_os = "linux"))]
pub fn ap_state(_iface: &str) -> Option<ApState> {
    None
}

pub fn on_air(iface: &str) -> Option<OnAir> {
    let ap = ap_state(iface)?;
    let conf = std::fs::read_to_string(ap_config::HOST_CONF).unwrap_or_default();
    Some(OnAir {
        ssid: ap.ssid,
        channel: ap.channel,
        security: Security::of_hostapd(&conf),
    })
}

#[cfg(not(target_os = "linux"))]
pub fn regulatory_country() -> Option<String> {
    None
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stations {
    pub count: usize,
    pub rates: Option<(u32, u32)>,
}

#[cfg(not(target_os = "linux"))]
pub fn stations(_iface: &str) -> Stations {
    Stations::default()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peer {
    pub mac: [u8; 6],
    pub signal_dbm: Option<i32>,
    pub down_rate: u32,
    pub up_rate: u32,
    pub connected_secs: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Joined {
    pub ssid: String,
    pub bssid: [u8; 6],
    pub freq_mhz: u32,
    pub width_mhz: u32,
}

#[cfg(not(target_os = "linux"))]
pub fn peers(_iface: &str) -> Vec<Peer> {
    Vec::new()
}

#[cfg(not(target_os = "linux"))]
pub fn joined(_iface: &str) -> Option<Joined> {
    None
}

pub fn mac_text(mac: &[u8; 6]) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "linux")]
use std::process::ExitCode;

#[cfg(target_os = "linux")]
const NETLINK_GENERIC: libc::c_int = 16;
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

const NL80211_CMD_GET_WIPHY: u8 = 1;
const NL80211_CMD_GET_REG: u8 = 31;
const NL80211_CMD_GET_INTERFACE: u8 = 5;
const NL80211_CMD_GET_STATION: u8 = 17;
const NL80211_CMD_GET_SCAN: u8 = 32;
const ATTR_IFINDEX: u16 = 3;
const ATTR_IFNAME: u16 = 4;
const ATTR_MAC: u16 = 6;
const ATTR_STA_INFO: u16 = 21;
const ATTR_BSS: u16 = 47;
const STA_INFO_SIGNAL: u16 = 7;
const STA_INFO_TX_BITRATE: u16 = 8;
const STA_INFO_RX_BITRATE: u16 = 14;
const STA_INFO_CONNECTED_TIME: u16 = 16;
const BSS_BSSID: u16 = 1;
const BSS_FREQUENCY: u16 = 2;
const BSS_INFORMATION_ELEMENTS: u16 = 6;
const BSS_STATUS: u16 = 9;
const BSS_STATUS_ASSOCIATED: u32 = 1;
const RATE_INFO_BITRATE: u16 = 2;
const RATE_INFO_BITRATE32: u16 = 5;
const ATTR_IFTYPE: u16 = 5;
const ATTR_WIPHY_FREQ: u16 = 38;
const ATTR_SSID: u16 = 52;
const ATTR_CHANNEL_WIDTH: u16 = 159;
const IFTYPE_AP: u32 = 3;
const ATTR_WIPHY: u16 = 1;
const ATTR_WIPHY_NAME: u16 = 2;
const ATTR_WIPHY_BANDS: u16 = 22;
const ATTR_REG_ALPHA2: u16 = 33;
const ATTR_SPLIT_WIPHY_DUMP: u16 = 174;
const BAND_ATTR_FREQS: u16 = 1;
const FREQ_ATTR_FREQ: u16 = 1;
const FREQ_ATTR_DISABLED: u16 = 2;
const FREQ_ATTR_NO_IR: u16 = 3;
const FREQ_ATTR_RADAR: u16 = 5;
const FREQ_ATTR_MAX_TX_POWER: u16 = 6;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x001;
const NLM_F_ACK: u16 = 0x004;
const NLM_F_DUMP: u16 = 0x300;

const HDR: usize = 20;

#[cfg(target_os = "linux")]
pub fn run() -> ExitCode {
    match listing() {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("[wifi] {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
pub fn listing() -> Result<String, Error> {
    let fd = open()?;
    let family = family_id(&fd)?;
    let mut out = String::new();
    if let Ok(country) = country(&fd, family) {
        out.push_str(&format!("country {country}\n"));
    }
    for radio in radios(&fd, family)? {
        out.push_str(&format!("phy {}\n", radio.name));
        for c in radio.channels {
            if let Some(ch) = Channel::of_freq(c.freq) {
                out.push_str(&format!(
                    "chan {} {} {} {}\n",
                    ch.number, c.freq, c.flags, c.dbm
                ));
            }
        }
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn open() -> Result<OwnedFd, Error> {
    // SAFETY: socket takes plain ints.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            NETLINK_GENERIC,
        )
    };
    if raw < 0 {
        return Err(netlink("socket"));
    }
    // SAFETY: raw is a fresh socket fd owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    // SAFETY: an all-zero sockaddr_nl is valid, it is plain integers.
    let mut local: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    local.nl_family = libc::AF_NETLINK as u16;
    // SAFETY: fd is open for the call and local is a sockaddr_nl of the size passed.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            &raw const local as *const libc::sockaddr,
            size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        return Err(netlink("bind"));
    }
    let timeout = libc::timeval {
        tv_sec: 3,
        tv_usec: 0,
    };
    // SAFETY: fd is open for the call and timeout is a timeval of the size passed.
    unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &raw const timeout as *const libc::c_void,
            size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    Ok(fd)
}

#[cfg(target_os = "linux")]
fn family_id(fd: &OwnedFd) -> Result<u16, Error> {
    let name = attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0");
    let request = message(GENL_ID_CTRL, CTRL_CMD_GETFAMILY, NLM_F_ACK, &name);
    for payload in call(fd, &request)? {
        for (kind, value) in Attrs(&payload[..]) {
            if kind == CTRL_ATTR_FAMILY_ID && value.len() >= 2 {
                return Ok(u16::from_ne_bytes([value[0], value[1]]));
            }
        }
    }
    Err(Error::NoNl80211)
}

#[cfg(target_os = "linux")]
pub fn ap_state(iface: &str) -> Option<ApState> {
    let fd = open().ok()?;
    let family = family_id(&fd).ok()?;
    let request = message(family, NL80211_CMD_GET_INTERFACE, NLM_F_DUMP, &[]);
    for payload in call(&fd, &request).ok()? {
        let mut name = None;
        let mut kind_of = None;
        let mut freq = None;
        let mut ssid = None;
        let mut width = 0;
        for (kind, value) in Attrs(&payload[..]) {
            let u32_of = |v: &[u8]| u32::from_ne_bytes([v[0], v[1], v[2], v[3]]);
            match kind {
                ATTR_IFNAME => name = Some(text(value)),
                ATTR_SSID => ssid = Some(text(value)),
                ATTR_IFTYPE if value.len() >= 4 => kind_of = Some(u32_of(value)),
                ATTR_WIPHY_FREQ if value.len() >= 4 => freq = Some(u32_of(value)),
                ATTR_CHANNEL_WIDTH if value.len() >= 4 => width = width_mhz(u32_of(value)),
                _ => {}
            }
        }
        if name.as_deref() == Some(iface) && kind_of == Some(IFTYPE_AP) {
            let ssid = ssid.filter(|s| !s.is_empty())?;
            return Some(ApState {
                ssid,
                channel: Channel::of_freq(freq?)?,
                width,
            });
        }
    }
    None
}

fn width_mhz(raw: u32) -> u32 {
    match raw {
        0 | 1 => 20,
        2 => 40,
        3 | 4 => 80,
        5 => 160,
        13 => 320,
        _ => 0,
    }
}

#[cfg(target_os = "linux")]
fn dump_of(iface: &str, cmd: u8) -> Option<Vec<Vec<u8>>> {
    let name = std::ffi::CString::new(iface).ok()?;
    // SAFETY: name is a nul-terminated C string that outlives the call.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 {
        return None;
    }
    let fd = open().ok()?;
    let family = family_id(&fd).ok()?;
    let request = message(
        family,
        cmd,
        NLM_F_DUMP,
        &attr(ATTR_IFINDEX, &index.to_ne_bytes()),
    );
    call(&fd, &request).ok()
}

#[cfg(target_os = "linux")]
pub fn stations(iface: &str) -> Stations {
    dump_of(iface, NL80211_CMD_GET_STATION)
        .map(|payloads| stations_in(&payloads))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn peers(iface: &str) -> Vec<Peer> {
    dump_of(iface, NL80211_CMD_GET_STATION)
        .map(|payloads| peers_in(&payloads))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn joined(iface: &str) -> Option<Joined> {
    let mut joined = joined_in(&dump_of(iface, NL80211_CMD_GET_SCAN)?)?;
    joined.width_mhz = width_of(iface).unwrap_or(0);
    Some(joined)
}

#[cfg(target_os = "linux")]
fn width_of(iface: &str) -> Option<u32> {
    for payload in dump_of(iface, NL80211_CMD_GET_INTERFACE)? {
        let mut name = None;
        let mut width = None;
        for (kind, value) in Attrs(&payload[..]) {
            match kind {
                ATTR_IFNAME => name = Some(text(value)),
                ATTR_CHANNEL_WIDTH if value.len() >= 4 => {
                    width = Some(width_mhz(u32_of(value)));
                }
                _ => {}
            }
        }
        if name.as_deref() == Some(iface) {
            return width.filter(|w| *w > 0);
        }
    }
    None
}

fn u32_of(v: &[u8]) -> u32 {
    u32::from_ne_bytes([v[0], v[1], v[2], v[3]])
}

fn mac_of(value: &[u8]) -> Option<[u8; 6]> {
    value.get(..6)?.try_into().ok()
}

fn peers_in(payloads: &[Vec<u8>]) -> Vec<Peer> {
    payloads
        .iter()
        .filter_map(|payload| {
            let mut peer = Peer::default();
            let mut info = None;
            for (kind, value) in Attrs(&payload[..]) {
                match kind {
                    ATTR_MAC => peer.mac = mac_of(value)?,
                    ATTR_STA_INFO => info = Some(value),
                    _ => {}
                }
            }
            for (kind, value) in Attrs(info?) {
                match kind {
                    STA_INFO_SIGNAL if !value.is_empty() => {
                        peer.signal_dbm = Some(i32::from(value[0] as i8));
                    }
                    STA_INFO_CONNECTED_TIME if value.len() >= 4 => {
                        peer.connected_secs = u32_of(value);
                    }
                    STA_INFO_RX_BITRATE => peer.down_rate = rate_mbps(value).unwrap_or(0),
                    STA_INFO_TX_BITRATE => peer.up_rate = rate_mbps(value).unwrap_or(0),
                    _ => {}
                }
            }
            Some(peer)
        })
        .collect()
}

fn ssid_of_ies(mut ies: &[u8]) -> Option<String> {
    while ies.len() >= 2 {
        let (id, len) = (ies[0], ies[1] as usize);
        let body = ies.get(2..2 + len)?;
        if id == 0 {
            return Some(String::from_utf8_lossy(body).into_owned());
        }
        ies = &ies[2 + len..];
    }
    None
}

fn joined_in(payloads: &[Vec<u8>]) -> Option<Joined> {
    payloads.iter().find_map(|payload| {
        let bss = Attrs(&payload[..]).find_map(|(kind, v)| (kind == ATTR_BSS).then_some(v))?;
        let mut joined = Joined::default();
        let mut associated = false;
        for (kind, value) in Attrs(bss) {
            match kind {
                BSS_BSSID => joined.bssid = mac_of(value)?,
                BSS_FREQUENCY if value.len() >= 4 => joined.freq_mhz = u32_of(value),
                BSS_INFORMATION_ELEMENTS => joined.ssid = ssid_of_ies(value).unwrap_or_default(),
                BSS_STATUS if value.len() >= 4 => {
                    associated = u32_of(value) == BSS_STATUS_ASSOCIATED;
                }
                _ => {}
            }
        }
        associated.then_some(joined)
    })
}

fn stations_in(payloads: &[Vec<u8>]) -> Stations {
    let mut found = Stations::default();
    for payload in payloads {
        let Some(info) =
            Attrs(&payload[..]).find_map(|(kind, info)| (kind == ATTR_STA_INFO).then_some(info))
        else {
            continue;
        };
        found.count += 1;
        found.rates = found.rates.or_else(|| rates_of(info));
    }
    found
}

fn rates_of(info: &[u8]) -> Option<(u32, u32)> {
    let mut down = None;
    let mut up = None;
    for (what, rate) in Attrs(info) {
        match what {
            STA_INFO_RX_BITRATE => down = rate_mbps(rate),
            STA_INFO_TX_BITRATE => up = rate_mbps(rate),
            _ => {}
        }
    }
    (down.is_some() || up.is_some()).then(|| (down.unwrap_or(0), up.unwrap_or(0)))
}

fn rate_mbps(attrs: &[u8]) -> Option<u32> {
    let mut wide = None;
    let mut narrow = None;
    for (kind, value) in Attrs(attrs) {
        match kind {
            RATE_INFO_BITRATE32 if value.len() >= 4 => {
                wide = Some(u32::from_ne_bytes([value[0], value[1], value[2], value[3]]));
            }
            RATE_INFO_BITRATE if value.len() >= 2 => {
                narrow = Some(u16::from_ne_bytes([value[0], value[1]]) as u32);
            }
            _ => {}
        }
    }
    Some(wide.or(narrow)? / 10)
}

#[cfg(target_os = "linux")]
pub fn regulatory_country() -> Option<String> {
    let fd = open().ok()?;
    let family = family_id(&fd).ok()?;
    country(&fd, family).ok()
}

#[cfg(target_os = "linux")]
fn country(fd: &OwnedFd, family: u16) -> Result<String, Error> {
    let request = message(family, NL80211_CMD_GET_REG, NLM_F_ACK, &[]);
    for payload in call(fd, &request)? {
        for (kind, value) in Attrs(&payload[..]) {
            if kind == ATTR_REG_ALPHA2 && value.len() >= 2 {
                return Ok(text(&value[..2]));
            }
        }
    }
    Err(Error::NoRegulatoryDomain)
}

#[cfg(target_os = "linux")]
struct Phy {
    id: u32,
    name: String,
    channels: Vec<Frequency>,
}

struct Frequency {
    freq: u32,
    flags: String,
    dbm: u32,
}

#[cfg(target_os = "linux")]
fn radios(fd: &OwnedFd, family: u16) -> Result<Vec<Phy>, Error> {
    let split = attr(ATTR_SPLIT_WIPHY_DUMP, &[]);
    let request = message(family, NL80211_CMD_GET_WIPHY, NLM_F_DUMP, &split);
    let mut radios: Vec<Phy> = Vec::new();
    for payload in call(fd, &request)? {
        let mut id = None;
        let mut name = None;
        let mut found = Vec::new();
        for (kind, value) in Attrs(&payload[..]) {
            match kind {
                ATTR_WIPHY if value.len() >= 4 => {
                    id = Some(u32::from_ne_bytes([value[0], value[1], value[2], value[3]]));
                }
                ATTR_WIPHY_NAME => name = Some(text(value)),
                ATTR_WIPHY_BANDS => {
                    for (_, band) in Attrs(value) {
                        for (kind, freqs) in Attrs(band) {
                            if kind == BAND_ATTR_FREQS {
                                found.extend(Attrs(freqs).filter_map(|(_, f)| frequency(f)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let Some(id) = id else { continue };
        let at = match radios.iter().position(|r| r.id == id) {
            Some(at) => at,
            None => {
                radios.push(Phy {
                    id,
                    name: String::new(),
                    channels: Vec::new(),
                });
                radios.len() - 1
            }
        };
        if let Some(name) = name {
            radios[at].name = name;
        }
        radios[at].channels.extend(found);
    }
    for radio in &mut radios {
        radio.channels.sort_by_key(|c| c.freq);
        radio.channels.dedup_by_key(|c| c.freq);
    }
    radios.retain(|radio| !radio.channels.is_empty());
    Ok(radios)
}

fn text(value: &[u8]) -> String {
    let end = value.iter().position(|b| *b == 0).unwrap_or(value.len());
    String::from_utf8_lossy(&value[..end]).into_owned()
}

fn frequency(attrs: &[u8]) -> Option<Frequency> {
    let mut freq = None;
    let mut dbm = 0;
    let mut flags = Vec::new();
    for (kind, value) in Attrs(attrs) {
        match kind {
            FREQ_ATTR_FREQ if value.len() >= 4 => {
                freq = Some(u32::from_ne_bytes([value[0], value[1], value[2], value[3]]));
            }
            FREQ_ATTR_MAX_TX_POWER if value.len() >= 4 => {
                dbm = u32::from_ne_bytes([value[0], value[1], value[2], value[3]]) / 100;
            }
            FREQ_ATTR_DISABLED => flags.push("disabled"),
            FREQ_ATTR_NO_IR => flags.push("no-ir"),
            FREQ_ATTR_RADAR => flags.push("radar"),
            _ => {}
        }
    }
    if flags.is_empty() {
        flags.push("ok");
    }
    Some(Frequency {
        freq: freq?,
        flags: flags.join(","),
        dbm,
    })
}

fn message(family: u16, cmd: u8, flags: u16, attrs: &[u8]) -> Vec<u8> {
    let len = HDR + attrs.len();
    let mut m = Vec::with_capacity(len);
    m.extend_from_slice(&(len as u32).to_ne_bytes());
    m.extend_from_slice(&family.to_ne_bytes());
    m.extend_from_slice(&(flags | NLM_F_REQUEST).to_ne_bytes());
    m.extend_from_slice(&1u32.to_ne_bytes());
    m.extend_from_slice(&0u32.to_ne_bytes());
    m.push(cmd);
    m.push(1);
    m.extend_from_slice(&0u16.to_ne_bytes());
    m.extend_from_slice(attrs);
    m
}

fn attr(kind: u16, payload: &[u8]) -> Vec<u8> {
    let len = 4 + payload.len();
    let mut a = Vec::with_capacity(align(len));
    a.extend_from_slice(&(len as u16).to_ne_bytes());
    a.extend_from_slice(&kind.to_ne_bytes());
    a.extend_from_slice(payload);
    a.resize(align(len), 0);
    a
}

const fn align(n: usize) -> usize {
    (n + 3) & !3
}

#[cfg(target_os = "linux")]
fn netlink(what: &'static str) -> Error {
    Error::Netlink {
        what,
        source: std::io::Error::last_os_error(),
    }
}

#[cfg(target_os = "linux")]
fn call(fd: &OwnedFd, request: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
    // SAFETY: fd is open for the call and request is readable for request.len() bytes.
    let sent = unsafe {
        libc::send(
            fd.as_raw_fd(),
            request.as_ptr() as *const libc::c_void,
            request.len(),
            0,
        )
    };
    if sent < 0 {
        return Err(netlink("send"));
    }

    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        // SAFETY: fd is open for the call and buf is writable for buf.len() bytes.
        let got = unsafe {
            libc::recv(
                fd.as_raw_fd(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
            )
        };
        if got <= 0 {
            return Err(netlink("recv"));
        }
        let mut rest = &buf[..got as usize];
        while rest.len() >= 16 {
            let len = u32::from_ne_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            let kind = u16::from_ne_bytes([rest[4], rest[5]]);
            if len < 16 || len > rest.len() {
                return Err(Error::Truncated);
            }
            match kind {
                NLMSG_DONE => return Ok(out),
                NLMSG_ERROR => {
                    let code = i32::from_ne_bytes([rest[16], rest[17], rest[18], rest[19]]);
                    if code != 0 {
                        return Err(Error::Kernel(code));
                    }
                    return Ok(out);
                }
                _ if len > HDR => out.push(rest[HDR..len].to_vec()),
                _ => {}
            }
            rest = &rest[align(len).min(rest.len())..];
        }
    }
}

struct Attrs<'a>(&'a [u8]);

impl<'a> Iterator for Attrs<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.len() < 4 {
            return None;
        }
        let len = u16::from_ne_bytes([self.0[0], self.0[1]]) as usize;
        let kind = u16::from_ne_bytes([self.0[2], self.0[3]]);
        if len < 4 || len > self.0.len() {
            return None;
        }
        let value = &self.0[4..len];
        self.0 = &self.0[align(len).min(self.0.len())..];
        Some((kind & 0x3fff, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_walked_with_their_padding() {
        let mut list = attr(1, &[0xaa]);
        list.extend(attr(2, &[1, 2, 3, 4]));
        let seen: Vec<_> = Attrs(&list[..])
            .map(|(kind, value)| (kind, value.to_vec()))
            .collect();
        assert_eq!(seen, vec![(1, vec![0xaa]), (2, vec![1, 2, 3, 4])]);
    }

    #[test]
    fn a_peer_carries_its_signal_rates_and_time() {
        let mut rate = attr(RATE_INFO_BITRATE32, &4330u32.to_ne_bytes());
        let mut info = attr(STA_INFO_SIGNAL, &[(-52i8) as u8]);
        info.extend(attr(STA_INFO_CONNECTED_TIME, &75u32.to_ne_bytes()));
        info.extend(attr(STA_INFO_RX_BITRATE, &rate));
        rate = attr(RATE_INFO_BITRATE, &1200u16.to_ne_bytes());
        info.extend(attr(STA_INFO_TX_BITRATE, &rate));
        let mut payload = attr(ATTR_MAC, &[2, 0, 0, 0xab, 0xcd, 0xef]);
        payload.extend(attr(ATTR_STA_INFO, &info));
        let peers = peers_in(&[payload]);
        assert_eq!(
            peers,
            [Peer {
                mac: [2, 0, 0, 0xab, 0xcd, 0xef],
                signal_dbm: Some(-52),
                down_rate: 433,
                up_rate: 120,
                connected_secs: 75,
            }]
        );
        assert_eq!(mac_text(&peers[0].mac), "02:00:00:ab:cd:ef");
    }

    #[test]
    fn only_the_associated_bss_counts_as_joined() {
        let bss = |status: u32| {
            let mut b = attr(BSS_BSSID, &[1, 2, 3, 4, 5, 6]);
            b.extend(attr(BSS_FREQUENCY, &5180u32.to_ne_bytes()));
            b.extend(attr(
                BSS_INFORMATION_ELEMENTS,
                &[0, 4, b'H', b'o', b'm', b'e', 1, 1, 0x82],
            ));
            b.extend(attr(BSS_STATUS, &status.to_ne_bytes()));
            attr(ATTR_BSS, &b)
        };
        assert_eq!(joined_in(&[bss(0)]), None);
        assert_eq!(
            joined_in(&[bss(0), bss(BSS_STATUS_ASSOCIATED)]),
            Some(Joined {
                ssid: "Home".into(),
                bssid: [1, 2, 3, 4, 5, 6],
                freq_mhz: 5180,
                width_mhz: 0,
            })
        );
    }

    #[test]
    fn a_string_stops_at_its_terminator() {
        assert_eq!(text(b"phy0\0"), "phy0");
        assert_eq!(text(b"phy0"), "phy0");
    }

    #[test]
    fn a_nested_type_keeps_only_its_number() {
        let list = attr(0x8000 | 22, &[]);
        let (kind, value) = Attrs(&list[..]).next().unwrap();
        assert_eq!(kind, 22);
        assert!(value.is_empty());
    }

    #[test]
    fn a_channel_carries_the_flags_and_the_power_the_kernel_set() {
        let mut usable = attr(FREQ_ATTR_FREQ, &5180u32.to_ne_bytes());
        usable.extend(attr(FREQ_ATTR_MAX_TX_POWER, &2000u32.to_ne_bytes()));
        let usable = frequency(&usable).unwrap();
        assert_eq!(
            (usable.freq, usable.flags.as_str(), usable.dbm),
            (5180, "ok", 20)
        );

        let mut dfs = attr(FREQ_ATTR_FREQ, &5260u32.to_ne_bytes());
        dfs.extend(attr(FREQ_ATTR_NO_IR, &[]));
        dfs.extend(attr(FREQ_ATTR_RADAR, &[]));
        let dfs = frequency(&dfs).unwrap();
        assert_eq!(
            (dfs.freq, dfs.flags.as_str(), dfs.dbm),
            (5260, "no-ir,radar", 0)
        );

        assert!(frequency(&attr(FREQ_ATTR_DISABLED, &[])).is_none());
    }

    #[test]
    fn a_request_carries_its_length_and_command() {
        let m = message(
            0x10,
            CTRL_CMD_GETFAMILY,
            NLM_F_ACK,
            &attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
        );
        assert_eq!(
            u32::from_ne_bytes([m[0], m[1], m[2], m[3]]) as usize,
            m.len()
        );
        assert_eq!(u16::from_ne_bytes([m[4], m[5]]), 0x10);
        assert_eq!(u16::from_ne_bytes([m[6], m[7]]), NLM_F_ACK | NLM_F_REQUEST);
        assert_eq!(m[16], CTRL_CMD_GETFAMILY);
        assert_eq!(&m[HDR + 4..], b"nl80211\0");
    }

    #[test]
    fn a_channel_width_comes_back_in_megahertz() {
        assert_eq!(super::width_mhz(1), 20);
        assert_eq!(super::width_mhz(2), 40);
        assert_eq!(super::width_mhz(3), 80);
        assert_eq!(super::width_mhz(5), 160);
        assert_eq!(super::width_mhz(99), 0);
    }

    #[test]
    fn one_station_dump_counts_the_phones_and_takes_the_first_rates() {
        let mut info = attr(
            STA_INFO_RX_BITRATE,
            &attr(RATE_INFO_BITRATE32, &8660u32.to_ne_bytes()),
        );
        info.extend(attr(
            STA_INFO_TX_BITRATE,
            &attr(RATE_INFO_BITRATE, &4000u16.to_ne_bytes()),
        ));
        let phone = attr(ATTR_STA_INFO, &info);
        let quiet = attr(ATTR_STA_INFO, &[]);
        let no_station = attr(ATTR_IFINDEX, &3u32.to_ne_bytes());
        assert_eq!(
            stations_in(&[quiet.clone(), phone, no_station]),
            Stations {
                count: 2,
                rates: Some((866, 400))
            }
        );
        assert_eq!(
            stations_in(&[quiet]),
            Stations {
                count: 1,
                rates: None
            }
        );
        assert_eq!(stations_in(&[]), Stations::default());
    }
}

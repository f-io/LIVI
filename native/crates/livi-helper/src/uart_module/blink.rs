// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use livi_base::hex::mac;
use livi_helper_stack::hfp::Hfp;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Chip, Kind, Profiles, Session, debug, held, keep};
use crate::bt_dongle::Arrival;
use crate::wireless::{Phone, Service};

const AA_PORT: &str = "/dev/auto_serial";
const CP_PORT: &str = "/dev/rf_serial";
const BT_PORT: &str = "/dev/BT_serial";
const STOCK_AA: &str = "com.syu.carlink";
const STOCK_CP: &str = "CarplayServer";
const STOCK_CP_DAEMON: &str = "CarplayService";
const ADDRESS: &str = "persist.blinkbt.addr";
const IAP2: &str = "00000000DECAFADEDECADEAFDECACAFE";
const IAP_PHONE_UUID: &str = "00000000-deca-fade-deca-deafdecacafe";
const HELLO: &str = "AT#VE\r\nAT#QN\r\nAT#QI\r\n";
const AA_BYTES: usize = 50;
const CP_BYTES: usize = 100;
const OPEN_AGAIN: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_secs(1);
const OPENED: &str = "LIVI_PORT_OPEN";

pub fn present() -> bool {
    Path::new(AA_PORT).exists() || Path::new(CP_PORT).exists()
}

pub fn address() -> Option<String> {
    let addr = read_address(Command::new("getprop").arg(ADDRESS))
        .or_else(|| read_address(Command::new("su").args(["-c", &format!("getprop {ADDRESS}")])))?;
    Some(mac(&addr))
}

fn read_address(cmd: &mut Command) -> Option<[u8; 6]> {
    let out = cmd.stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let hex: String = text.trim().chars().filter(|c| *c != ':').collect();
    (hex.len() == 12)
        .then(|| livi_base::hex::decode(&hex)?.try_into().ok())
        .flatten()
}

fn stock_enabled() -> bool {
    Command::new("pm")
        .args(["list", "packages", "-e", STOCK_AA])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l.trim() == format!("package:{STOCK_AA}"))
        })
}

fn bridge(port: &str) -> String {
    [
        &format!("P=$(readlink -f {port})"),
        "[ -c \"$P\" ] || exit 3",
        "OLD=$(stty -g < \"$P\") || exit 4",
        "stty raw -echo -iuclc -icrnl -inlcr -igncr -ixon -ixoff -opost < \"$P\" || exit 5",
        "exec 3<>\"$P\" || exit 6",
        "cat <&3 &",
        "R=$!",
        "trap 'kill $R 2>/dev/null; stty \"$OLD\" < \"$P\"' EXIT HUP INT TERM",
        &format!("echo {OPENED}"),
        "cat >&3",
    ]
    .join("\n")
}

fn stop_stock_carplay() -> String {
    [
        &format!("setprop ctl.stop {STOCK_CP}"),
        &format!(
            "for i in 1 2 3 4 5 6 7 8 9 10; do pidof {STOCK_CP_DAEMON} >/dev/null 2>&1 || break; sleep 0.3; done"
        ),
        &format!("pidof {STOCK_CP_DAEMON} >/dev/null 2>&1 && exit 8"),
        "",
    ]
    .join("\n")
}

struct Port {
    child: Child,
    input: Mutex<Option<ChildStdin>>,
}

impl Port {
    fn write(&self, text: &str) -> bool {
        self.input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|i| {
                i.write_all(text.as_bytes())
                    .and_then(|()| i.flush())
                    .is_ok()
            })
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.input.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn open(path: &str, root_only: bool) -> Result<(Port, BufReader<ChildStdout>), String> {
    let mut tried = Vec::new();
    for root in [false, true] {
        if root_only && !root {
            continue;
        }
        let mut cmd = if root {
            let guard = if path == CP_PORT {
                stop_stock_carplay()
            } else {
                String::new()
            };
            let mut su = Command::new("su");
            su.args(["-c", &format!("{guard}{}", bridge(path))]);
            su
        } else {
            let mut sh = Command::new("sh");
            sh.args(["-c", &bridge(path)]);
            sh
        };
        let mut child = match cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                tried.push(format!("{}: {e}", if root { "su" } else { "sh" }));
                continue;
            }
        };
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            continue;
        };
        let mut reader = BufReader::new(output);
        let mut first = String::new();
        if reader.read_line(&mut first).is_ok() && first.trim() == OPENED {
            println!(
                "[blink] {path} is open{}",
                if root { " through root" } else { "" }
            );
            let port = Port {
                child,
                input: Mutex::new(Some(input)),
            };
            return Ok((port, reader));
        }
        let _ = child.kill();
        let status = child.wait().map(|s| s.to_string()).unwrap_or_default();
        tried.push(format!("{} {status}", if root { "su" } else { "sh" }));
    }
    Err(format!("{path} does not open: {}", tried.join(", ")))
}

fn read_lines(kind: Kind, mut from: BufReader<ChildStdout>, to: Sender<(Kind, Option<String>)>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(1..) => {
                let text = String::from_utf8_lossy(&line).trim().to_ascii_uppercase();
                if !text.is_empty() && to.send((kind, Some(text))).is_err() {
                    return;
                }
            }
            _ => {
                let _ = to.send((kind, None));
                return;
            }
        }
    }
}

struct Blink {
    aa: Option<Port>,
    cp: Option<Port>,
    asked: Mutex<Option<Instant>>,
}

impl Blink {
    fn port(&self, kind: Kind) -> Option<&Port> {
        match kind {
            Kind::AndroidAuto => self.aa.as_ref(),
            Kind::Carplay => self.cp.as_ref(),
        }
    }
}

fn hex_lines(prefix: &str, bytes: &[u8], per_line: usize) -> String {
    let mut text = String::with_capacity(bytes.len() * 2 + bytes.len() / per_line * 8 + 8);
    for chunk in bytes.chunks(per_line) {
        text.push_str(prefix);
        text.push_str(&livi_base::hex::encode(chunk));
        text.push_str("\r\n");
    }
    text.make_ascii_uppercase();
    text
}

impl Blink {
    fn close_iap2(&self) -> bool {
        self.port(Kind::Carplay)
            .is_some_and(|p| p.write("AT#SH\r\n"))
    }
}

const DROPPED: &str = "sys.livi.fyt_dropped";
static TOLD: AtomicU8 = AtomicU8::new(u8::MAX);

fn root(script: &str) -> bool {
    Command::new("su")
        .args(["-c", script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn give_back() -> String {
    format!(
        "[ \"$(getprop {DROPPED})\" = 1 ] && setprop {DROPPED} 0 && printf \"AT-CC\\r\\n\" > {BT_PORT}"
    )
}

fn take_phone() -> bool {
    let taken = root(&format!(
        "[ -e {BT_PORT} ] && printf \"AT-CD\\r\\n\" > {BT_PORT} && setprop {DROPPED} 1"
    ));
    if taken {
        println!("[blink] the phone is off the module while carplay runs");
    } else {
        eprintln!("[blink] AT-CD did not reach {BT_PORT}");
    }
    taken
}

fn watch_exit() {
    let body = format!(
        "while [ -d /proc/{} ]; do sleep 2; done; setprop sys.carlink.type 0; {}",
        std::process::id(),
        give_back()
    );
    if !root(&format!(
        "nohup sh -c '{body}' </dev/null >/dev/null 2>&1 &"
    )) {
        eprintln!("[blink] nothing gives the phone back if LIVI is killed");
    }
}

pub fn projection(kind: u8) {
    static WORKER: std::sync::OnceLock<Mutex<Sender<u8>>> = std::sync::OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<u8>();
        std::thread::spawn(move || {
            watch_exit();
            while let Ok(kind) = rx.recv() {
                tell(kind);
            }
        });
        Mutex::new(tx)
    });
    let _ = worker.lock().unwrap_or_else(|e| e.into_inner()).send(kind);
}

fn tell(kind: u8) {
    if TOLD.swap(kind, Ordering::Relaxed) == kind {
        return;
    }
    root(&format!("setprop sys.carlink.type {kind}"));
    if kind != 1 && root(&give_back()) {
        println!("[blink] the phone is back on the module");
    }
}

impl Chip for Blink {
    fn send(&self, to: Kind, bytes: &[u8]) -> bool {
        let text = match to {
            Kind::AndroidAuto => hex_lines("AT#ZA", bytes, AA_BYTES),
            Kind::Carplay => hex_lines("AT#SG", bytes, CP_BYTES),
        };
        self.port(to).is_some_and(|p| p.write(&text))
    }

    fn open_iap2(&self, peer: &str) -> bool {
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        if asked.is_some_and(|at| at.elapsed() < OPEN_AGAIN) {
            return true;
        }
        *asked = Some(Instant::now());
        self.port(Kind::Carplay)
            .is_some_and(|p| p.write(&format!("AT#SP{}{IAP2}\r\n", peer.replace(':', ""))))
    }

    fn drop_phone(&self) -> bool {
        let closed = self.close_iap2();
        take_phone();
        closed
    }

    fn ended(&self, kind: Kind) {
        if kind == Kind::Carplay {
            *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.close_iap2();
        }
    }
}

fn address_of(hex: &str) -> Option<[u8; 6]> {
    (hex.len() == 12).then(|| livi_base::hex::decode(hex)?.try_into().ok())?
}

#[derive(Default)]
struct Offers {
    iap2: bool,
}

fn line(session: &mut Session, offers: &mut Offers, kind: Kind, line: &str) {
    let (code, rest) = line.split_at(line.len().min(2));
    if !matches!(code, "ZB" | "SI") && debug() {
        println!("[blink] {line}");
    }
    match (kind, code) {
        (_, "JH") => {
            if let Some(addr) = address_of(rest) {
                session.phone(addr);
            }
        }
        (Kind::AndroidAuto, "AA") => session.open(Kind::AndroidAuto),
        (Kind::AndroidAuto, "ZB") => {
            if let Some(bytes) = livi_base::hex::decode(rest) {
                session.data_on(Kind::AndroidAuto, &bytes);
            }
        }
        (Kind::Carplay, "US") => offers.iap2 = false,
        (Kind::Carplay, "UU") => offers.iap2 |= rest.eq_ignore_ascii_case(IAP2),
        (Kind::Carplay, "UE") if offers.iap2 && !session.has(Kind::Carplay) => {
            session.offers_iap2()
        }
        (Kind::Carplay, "SV") if !session.has(Kind::Carplay) => session.open(Kind::Carplay),
        (Kind::Carplay, "SI") => {
            if let Some(bytes) = livi_base::hex::decode(rest) {
                session.data_on(Kind::Carplay, &bytes);
            }
        }
        (_, "SS") if session.has(kind) => session.close(),
        _ => {}
    }
}

fn serve(rt: &Handle, profiles: Profiles) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let aa = match (
        profiles.android_auto.is_some() && Path::new(AA_PORT).exists(),
        stock_enabled(),
    ) {
        (true, true) => {
            eprintln!(
                "[blink] {STOCK_AA} owns {AA_PORT}, disable it for android auto over the module"
            );
            None
        }
        (true, false) => Some(open(AA_PORT, false)?),
        (false, _) => None,
    };
    let cp = if profiles.carplay.is_some() && Path::new(CP_PORT).exists() {
        Some(open(CP_PORT, true)?)
    } else {
        None
    };
    if aa.is_none() && cp.is_none() {
        return Err("no port of the module to serve".into());
    }
    let mut ports = (None, None);
    for (kind, opened) in [(Kind::AndroidAuto, aa), (Kind::Carplay, cp)] {
        if let Some((port, reader)) = opened {
            let tx = tx.clone();
            std::thread::spawn(move || read_lines(kind, reader, tx));
            match kind {
                Kind::AndroidAuto => ports.0 = Some(port),
                Kind::Carplay => ports.1 = Some(port),
            }
        }
    }
    drop(tx);
    let chip = Arc::new(Blink {
        aa: ports.0,
        cp: ports.1,
        asked: Mutex::new(None),
    });
    if let Some(cp) = chip.port(Kind::Carplay) {
        cp.write(HELLO);
    }
    let mut session = Session::new(chip.clone(), rt, profiles);
    if let Some(addr) = read_address(Command::new("getprop").arg(ADDRESS)) {
        session.own(addr);
    }
    let mut offers = Offers::default();
    loop {
        match rx.recv_timeout(TICK) {
            Ok((kind, Some(text))) => line(&mut session, &mut offers, kind, &text),
            Ok((_, None)) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        session.tick();
    }
    Err("a port of the module closed".into())
}

fn forward(android_auto: bool, to: UnboundedSender<Phone>) -> UnboundedSender<Arrival> {
    let (tx, mut arrivals) = unbounded_channel::<Arrival>();
    tokio::spawn(async move {
        while let Some(arrival) = arrivals.recv().await {
            let fd = arrival
                .stream
                .into_std()
                .and_then(|s| s.set_nonblocking(false).map(|()| s));
            match fd {
                Ok(s) => {
                    let phone = Phone {
                        fd: s.into(),
                        peer: arrival.peer,
                        service: if android_auto {
                            Service::AndroidAuto
                        } else {
                            Service::Iap
                        },
                    };
                    if to.send(phone).is_err() {
                        return;
                    }
                }
                Err(e) => eprintln!("[blink] {e}"),
            }
        }
    });
    tx
}

pub fn phones(
    _name: &str,
    carplay: bool,
    android_auto: bool,
) -> Result<UnboundedReceiver<Phone>, String> {
    let rt = Handle::current();
    let _inside = rt.enter();
    let (tx, rx) = unbounded_channel();
    let profiles = Profiles {
        carplay: carplay.then(|| forward(false, tx.clone())),
        android_auto: android_auto.then(|| forward(true, tx.clone())),
        hfp: Hfp::default(),
    };
    rt.spawn(keep(move |rt: &Handle| serve(rt, profiles.clone())));
    println!("[blink] phones pair with the module, Android's own bluetooth stays out");
    Ok(rx)
}

pub fn page(mac: &str, uuid: &str) -> Result<(), String> {
    if !uuid.eq_ignore_ascii_case(IAP_PHONE_UUID) {
        return Err("the module connects this phone itself".into());
    }
    if held(mac).is_none() {
        return Err(format!("the module has no link to {mac}"));
    }
    match super::port() {
        Some(chip) if chip.open_iap2(mac) => Ok(()),
        _ => Err("the module's bluetooth is not up".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_go_out_in_hex_lines_of_the_port_width() {
        let bytes: Vec<u8> = (0..51).collect();
        let text = hex_lines("AT#ZA", &bytes, AA_BYTES);
        let lines: Vec<&str> = text.split("\r\n").filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1], "AT#ZA32");
        assert_eq!(lines[0].len(), 5 + 100);
    }

    #[test]
    fn a_phone_address_is_twelve_digits() {
        assert_eq!(
            address_of("A1B2C3D4E5F6"),
            Some([0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6])
        );
        assert_eq!(address_of("A1B2"), None);
    }
}

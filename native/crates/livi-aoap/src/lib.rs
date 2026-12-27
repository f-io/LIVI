// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#![cfg(usb_host)]

#[cfg(target_os = "android")]
extern crate nusb_android as nusb;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};

use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient, TransferError};
use nusb::{Device, DeviceId, DeviceInfo, ErrorKind};

use livi_session_io::hotplug::{self, Event};
use livi_session_io::usb::{UsbStream, open_pipe};

const GOOGLE_VID: u16 = 0x18d1;
const ACCESSORY_PIDS: [u16; 6] = [0x2d00, 0x2d01, 0x2d02, 0x2d03, 0x2d04, 0x2d05];
const PHONE_VENDORS: [u16; 18] = [
    0x0489, 0x04dd, 0x04e8, 0x0b05, 0x0bb4, 0x0e8d, 0x0fce, 0x1004, 0x109b, 0x12d1, 0x17ef, 0x18d1,
    0x19d2, 0x22b8, 0x22d9, 0x2717, 0x2a70, 0x2d95,
];
const NON_PHONE_INTERFACE_CLASSES: [u8; 10] =
    [0x01, 0x02, 0x03, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0e, 0xe0];
const WIRELESS_CONTROLLER_CLASS: u8 = 0xe0;

const REQ_GET_PROTOCOL: u8 = 51;
const REQ_SEND_STRING: u8 = 52;
const REQ_START: u8 = 53;
const AOAP_STRINGS: [(u16, &str); 6] = [
    (0, "Android"),
    (1, "Android Auto"),
    (2, "LIVI Wired Android Auto host"),
    (3, "2.0.1"),
    (4, "https://github.com/f-io/LIVI"),
    (5, "LIVI-0001"),
];

const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const RESET_WINDOW: Duration = Duration::from_secs(3);
const RESET_RETRIES: usize = 10;
const RESET_RETRY: Duration = Duration::from_millis(100);
const RESETS: bool = !cfg!(target_os = "android");
const RESTART_SETTLE: Duration = Duration::from_secs(2);

pub struct Phone {
    pub label: String,
    pub serial: String,
}

pub struct End {
    pub parked: bool,
    pub running: bool,
}

type Session = Pin<Box<dyn Future<Output = Option<End>> + Send>>;
type OnPhone = dyn Fn(UsbStream, Phone, Arc<Notify>) -> Session + Send + Sync;

#[derive(Default)]
struct Phones {
    busy: HashSet<DeviceId>,
    failed: HashSet<DeviceId>,
    serial_of: HashMap<DeviceId, String>,
    parked: HashSet<String>,
    resetting: HashMap<String, Instant>,
    cancel: HashMap<DeviceId, Arc<Notify>>,
    leftover: HashSet<String>,
    on_request: bool,
    waiting: HashMap<DeviceId, DeviceInfo>,
    arrived: Arc<Notify>,
}

type Shared = Arc<Mutex<Phones>>;

impl Phones {
    fn take_waiting(&mut self, serial: &str) -> Option<DeviceInfo> {
        let id = *self
            .waiting
            .iter()
            .find(|(_, info)| info.serial_number().unwrap_or("") == serial)?
            .0;
        self.busy.insert(id);
        self.waiting.remove(&id)
    }
}

#[derive(Clone, Default)]
pub struct Control(Shared);

impl Control {
    pub fn on_request() -> Self {
        let control = Self::default();
        control.0.lock().unwrap().on_request = true;
        control
    }

    pub async fn start(&self, serial: &str) -> Result<(), String> {
        let info = loop {
            let arrived = self.0.lock().unwrap().arrived.clone();
            let arrived = arrived.notified_owned();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(info) = self.0.lock().unwrap().take_waiting(serial) {
                break info;
            }
            arrived.await;
        };
        request(&self.0, &info, serial).await
    }

    pub fn restart(&self, serial: &str) -> usize {
        let p = self.0.lock().unwrap();
        let mut n = 0;
        for (id, cancel) in &p.cancel {
            let matches = serial.is_empty() || p.serial_of.get(id).is_some_and(|s| s == serial);
            if matches {
                cancel.notify_one();
                n += 1;
            }
        }
        n
    }
}

pub async fn run<S>(
    control: Control,
    on_phone: impl Fn(UsbStream, Phone, Arc<Notify>) -> S + Send + Sync + 'static,
    subscribed: impl Future<Output = ()> + Send + 'static,
) where
    S: Future<Output = Option<End>> + Send + 'static,
{
    let on_phone: Arc<OnPhone> =
        Arc::new(move |io, phone, cancel| -> Session { Box::pin(on_phone(io, phone, cancel)) });
    let phones: Shared = control.0;
    let (ready_tx, ready) = watch::channel(false);
    tokio::spawn(async move {
        subscribed.await;
        let _ = ready_tx.send(true);
    });
    hotplug::watch("aa-usb", |ev| match ev {
        Event::Present(info) => seen(&phones, &on_phone, &ready, info, true),
        Event::Listed => println!("[aa-usb] watching for phones"),
        Event::Arrived(info) => seen(&phones, &on_phone, &ready, info, false),
        Event::Left(id) => gone(&phones, id),
    })
    .await;
}

fn label(serial: &str) -> String {
    if serial.is_empty() {
        "usb:phone".to_owned()
    } else {
        format!("usb:{serial}")
    }
}

pub fn is_phone(info: &DeviceInfo) -> bool {
    is_accessory(info) || is_candidate(info)
}

fn is_accessory(info: &DeviceInfo) -> bool {
    info.vendor_id() == GOOGLE_VID && ACCESSORY_PIDS.contains(&info.product_id())
}

fn is_candidate(info: &DeviceInfo) -> bool {
    if !PHONE_VENDORS.contains(&info.vendor_id()) {
        return false;
    }
    if info.class() != 0x00 && info.class() != 0xff {
        return false;
    }
    let interfaces: Vec<u8> = info.interfaces().map(|i| i.class()).collect();
    if interfaces.contains(&WIRELESS_CONTROLLER_CLASS) {
        return false;
    }
    interfaces.is_empty()
        || !interfaces
            .iter()
            .all(|c| NON_PHONE_INTERFACE_CLASSES.contains(c))
}

fn seen(
    phones: &Shared,
    on_phone: &Arc<OnPhone>,
    ready: &watch::Receiver<bool>,
    info: DeviceInfo,
    at_startup: bool,
) {
    let id = info.id();
    let serial = info.serial_number().unwrap_or("").to_owned();
    let accessory = is_accessory(&info);
    let candidate = !accessory && is_candidate(&info);
    if !accessory && !candidate {
        return;
    }
    {
        let mut p = phones.lock().unwrap();
        if p.busy.contains(&id) || p.failed.contains(&id) {
            return;
        }
        if !serial.is_empty() {
            p.serial_of.insert(id, serial.clone());
        }
        if candidate {
            p.leftover.remove(&serial);
        } else if p.leftover.contains(&serial) {
            return;
        }
        if candidate && p.parked.contains(&serial) {
            println!(
                "[aa-usb] {}: parked since the main process closed it",
                label(&serial)
            );
            return;
        }
        if candidate && p.on_request {
            p.waiting.insert(id, info);
            p.arrived.notify_waiters();
            return;
        }
        p.busy.insert(id);
    }
    let phones = phones.clone();
    if accessory {
        let on_phone = on_phone.clone();
        let mut ready = ready.clone();
        let cancel = Arc::new(Notify::new());
        phones.lock().unwrap().cancel.insert(id, cancel.clone());
        tokio::spawn(async move {
            if !(at_startup && release_leftover(&phones, &info, &serial).await) {
                let unplugged = tokio::select! {
                    _ = async { let _ = ready.wait_for(|r| *r).await; } => false,
                    _ = cancel.notified() => true,
                };
                if !unplugged {
                    serve(&phones, &on_phone, info, serial, cancel).await;
                }
            }
            let mut p = phones.lock().unwrap();
            p.busy.remove(&id);
            p.cancel.remove(&id);
        });
    } else {
        tokio::spawn(async move { request(&phones, &info, &serial).await });
    }
}

async fn request(phones: &Shared, info: &DeviceInfo, serial: &str) -> Result<(), String> {
    let l = label(serial);
    println!(
        "[aa-usb] {l}: phone candidate {:04x}:{:04x}, switching to accessory mode",
        info.vendor_id(),
        info.product_id()
    );
    let switched = switch(info).await;
    let mut p = phones.lock().unwrap();
    match &switched {
        Ok(()) => println!("[aa-usb] {l}: accessory mode requested"),
        Err(e) => {
            eprintln!("[aa-usb] {l}: aoap: {e}");
            p.failed.insert(info.id());
        }
    }
    p.busy.remove(&info.id());
    switched
}

fn gone(phones: &Shared, id: DeviceId) {
    let mut p = phones.lock().unwrap();
    if let Some(c) = p.cancel.get(&id) {
        c.notify_waiters();
    }
    p.busy.remove(&id);
    p.failed.remove(&id);
    p.waiting.remove(&id);
    let Some(serial) = p.serial_of.remove(&id) else {
        return;
    };
    if let Some(at) = p.resetting.remove(&serial)
        && at.elapsed() <= RESET_WINDOW
    {
        return;
    }
    if p.parked.remove(&serial) {
        println!("[aa-usb] {}: unplugged, no longer parked", label(&serial));
    }
}

async fn switch(info: &DeviceInfo) -> Result<(), String> {
    let dev = info.open().await.map_err(|e| format!("open: {e}"))?;
    let reply = dev
        .control_in(
            ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Device,
                request: REQ_GET_PROTOCOL,
                value: 0,
                index: 0,
                length: 2,
            },
            CONTROL_TIMEOUT,
        )
        .await
        .map_err(|e| format!("get protocol: {e}"))?;
    if reply.len() < 2 {
        return Err("get protocol: short reply".into());
    }
    let version = u16::from_le_bytes([reply[0], reply[1]]);
    if version < 1 {
        return Err(format!("protocol {version} not supported"));
    }
    for (index, text) in AOAP_STRINGS {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        vendor_out(&dev, REQ_SEND_STRING, index, &data)
            .await
            .map_err(|e| format!("send string {index}: {e}"))?;
    }
    vendor_out(&dev, REQ_START, 0, &[])
        .await
        .map_err(|e| format!("start: {e}"))
}

async fn restart(info: &DeviceInfo) -> Result<(), String> {
    reconfigure(info).await?;
    tokio::time::sleep(RESTART_SETTLE).await;
    switch(info).await
}

async fn reconfigure(info: &DeviceInfo) -> Result<(), String> {
    let dev = info.open().await.map_err(|e| format!("open: {e}"))?;
    let config = dev
        .active_configuration()
        .map_err(|e| format!("configuration: {e}"))?
        .configuration_value();
    dev.set_configuration(config)
        .await
        .map_err(|e| format!("set configuration {config}: {e}"))
}

async fn vendor_out(
    dev: &Device,
    request: u8,
    index: u16,
    data: &[u8],
) -> Result<(), TransferError> {
    dev.control_out(
        ControlOut {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request,
            value: 0,
            index,
            data,
        },
        CONTROL_TIMEOUT,
    )
    .await
}

async fn release_leftover(phones: &Shared, info: &DeviceInfo, serial: &str) -> bool {
    let l = label(serial);
    if !RESETS {
        match restart(info).await {
            Ok(()) => {
                println!("[aa-usb] {l}: accessory left over from an earlier run, restarted it");
                return false;
            }
            Err(e) => eprintln!("[aa-usb] {l}: restart: {e}"),
        }
    }
    if !serial.is_empty() {
        phones.lock().unwrap().leftover.insert(serial.to_owned());
    }
    if !RESETS {
        println!("[aa-usb] {l}: accessory left over from an earlier run, waiting for a replug");
        return true;
    }
    println!("[aa-usb] {l}: accessory left over from an earlier run, resetting it");
    let reset = match info.open().await {
        Ok(dev) => dev.reset().await.map_err(|e| format!("reset: {e}")),
        Err(e) => Err(format!("open accessory: {e}")),
    };
    if let Err(e) = &reset {
        eprintln!("[aa-usb] {l}: {e}");
        phones.lock().unwrap().leftover.remove(serial);
    }
    reset.is_ok()
}

async fn serve(
    phones: &Shared,
    on_phone: &Arc<OnPhone>,
    info: DeviceInfo,
    serial: String,
    cancel: Arc<Notify>,
) {
    let l = label(&serial);
    let mut restarted = RESETS;
    let (dev, end) = loop {
        let dev = match info.open().await {
            Ok(d) => d,
            Err(e) => {
                eprintln!("[aa-usb] {l}: open accessory: {e}");
                return;
            }
        };
        let pipe = match open_pipe(&dev).await {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[aa-usb] {l}: {e}");
                return;
            }
        };
        println!("[aa-usb] {l}: accessory up");
        let phone = Phone {
            label: l.clone(),
            serial: serial.clone(),
        };
        let Some(end) = on_phone(UsbStream::new(pipe), phone, cancel.clone()).await else {
            return;
        };
        if end.running || std::mem::replace(&mut restarted, true) {
            break (dev, end);
        }
        drop(dev);
        match restart(&info).await {
            Ok(()) => println!("[aa-usb] {l}: setup failed, restarted the accessory"),
            Err(e) => {
                eprintln!("[aa-usb] {l}: restart: {e}");
                return;
            }
        }
    };
    if !serial.is_empty() {
        let mut p = phones.lock().unwrap();
        if end.parked {
            p.parked.insert(serial.clone());
        }
        if RESETS {
            p.resetting.insert(serial.clone(), Instant::now());
        }
    }
    if !RESETS {
        return;
    }
    let mut tries = RESET_RETRIES;
    loop {
        match dev.reset().await {
            Ok(()) => break,
            Err(e) if e.kind() == ErrorKind::Busy && tries > 0 => {
                tries -= 1;
                tokio::time::sleep(RESET_RETRY).await;
            }
            Err(e) => {
                eprintln!("[aa-usb] {l}: reset: {e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_names_the_serial_or_falls_back() {
        assert_eq!(label("39181FDJH00276"), "usb:39181FDJH00276");
        assert_eq!(label(""), "usb:phone");
    }
}

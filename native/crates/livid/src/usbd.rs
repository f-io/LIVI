// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use livi_aoap::{Control, End};
use livi_net::port::USB_PHONE;
use livi_net::usb_phone::{self, ANDROID, Command, IPHONE, Phone};
use livi_session_io::hotplug::{self, DeviceInfo, Event};
use livi_session_io::usb::UsbStream;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, watch};

const APPLE_VID: u16 = 0x05ac;
const IPHONE_PIDS: std::ops::RangeInclusive<u16> = 0x1290..=0x12af;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const HOST_LOST: Duration = Duration::from_secs(3);
const LAST_WORDS: Duration = Duration::from_secs(1);
const START_WAIT: Duration = Duration::from_secs(10);
const NETWORK_WAIT: Duration = Duration::from_secs(5);
const NETWORK_POLL: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct Port {
    phones: watch::Receiver<Vec<Phone>>,
    android: Control,
    asked: Arc<Mutex<HashMap<String, TcpStream>>>,
    iphones: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

pub fn run() -> i32 {
    let listener = match TcpListener::bind(("0.0.0.0", USB_PHONE)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[usbd] bind :{USB_PHONE}: {e}");
            return 1;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[usbd] runtime: {e}");
            return 1;
        }
    };
    println!("[usbd] listening on :{USB_PHONE}");
    let (seen, phones) = watch::channel(Vec::new());
    let port = Port {
        phones,
        android: Control::on_request(),
        asked: Arc::default(),
        iphones: Arc::default(),
    };
    let (hosts, handle) = (port.clone(), runtime.handle().clone());
    std::thread::spawn(move || accept(&listener, &hosts, &handle));
    runtime.block_on(async {
        tokio::spawn(watch_port(seen));
        let asked = port.asked.clone();
        livi_aoap::run(
            port.android.clone(),
            move |io, phone, cancel| {
                let host = asked.lock().unwrap().remove(&phone.serial);
                serve(host, io, phone.label, cancel)
            },
            std::future::ready(()),
        )
        .await;
    });
    1
}

fn accept(listener: &TcpListener, port: &Port, runtime: &tokio::runtime::Handle) {
    for stream in livi_net::bridge::from_usb(listener) {
        match command(&stream) {
            Ok(Command::List) => drop(runtime.spawn(list(port.phones.clone(), stream))),
            Ok(Command::Start(phone)) => drop(runtime.spawn(start(port.clone(), phone, stream))),
            Err(e) => eprintln!("[usbd] host: {e}"),
        }
    }
}

fn command(stream: &TcpStream) -> io::Result<Command> {
    stream.set_nodelay(true)?;
    livi_net::tunnel::notice_loss(stream, Some(HOST_LOST))?;
    stream.set_read_timeout(Some(COMMAND_TIMEOUT))?;
    let mut line = String::new();
    BufReader::new(stream.take(usb_phone::LINE_MAX as u64)).read_line(&mut line)?;
    let command = Command::parse(&line)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("said {line:?}")))?;
    stream.set_read_timeout(None)?;
    stream.set_nonblocking(true)?;
    Ok(command)
}

async fn list(mut phones: watch::Receiver<Vec<Phone>>, host: TcpStream) -> io::Result<()> {
    let mut host = tokio::net::TcpStream::from_std(host)?;
    let mut closed = [0];
    loop {
        let line = usb_phone::phones_line(&phones.borrow_and_update());
        host.write_all(line.as_bytes()).await?;
        tokio::select! {
            changed = phones.changed() => if changed.is_err() { return Ok(()) },
            _ = host.read(&mut closed) => return Ok(()),
        }
    }
}

async fn start(port: Port, phone: Phone, host: TcpStream) -> io::Result<()> {
    if phone.kind == IPHONE {
        let turn = port
            .iphones
            .lock()
            .unwrap()
            .entry(phone.serial.clone())
            .or_default()
            .clone();
        let _turn = turn.lock().await;
        return iphone(&phone.serial, host).await;
    }
    port.asked
        .lock()
        .unwrap()
        .insert(phone.serial.clone(), host);
    let started = tokio::time::timeout(START_WAIT, port.android.start(&phone.serial)).await;
    if let Ok(Ok(())) = started {
        return Ok(());
    }
    let host = port.asked.lock().unwrap().remove(&phone.serial);
    match (started, host) {
        (Ok(Err(e)), Some(host)) => refuse(host, &e).await,
        _ => Ok(()),
    }
}

async fn iphone(serial: &str, host: TcpStream) -> io::Result<()> {
    println!("[usbd] iphone {serial}: the host starts carplay");
    let _restore = DefaultConfig(serial.to_owned());
    match carplay(serial).await {
        Ok(usb) => {
            let ended = relay_iphone(usb, host).await;
            println!("[usbd] iphone {serial}: session over");
            ended
        }
        Err(e) => {
            eprintln!("[usbd] iphone {serial}: {e}");
            refuse(host, &e.to_string()).await
        }
    }
}

struct DefaultConfig(String);

impl Drop for DefaultConfig {
    fn drop(&mut self) {
        iap2_usbmux::restore_default_config(&self.0);
    }
}

async fn carplay(serial: &str) -> Result<UsbStream, Box<dyn std::error::Error + Send + Sync>> {
    let phone = serial.to_owned();
    tokio::task::spawn_blocking(move || iap2_usbmux::ensure_carplay_config(&phone)).await??;
    let deadline = tokio::time::Instant::now() + NETWORK_WAIT;
    let iface = loop {
        match iap2_usbmux::ncm_iface(serial) {
            Ok(iface) => break iface,
            Err(e) if tokio::time::Instant::now() >= deadline => return Err(e.into()),
            Err(_) => tokio::time::sleep(NETWORK_POLL).await,
        }
    };
    livi_net::bridge::join(&iface)?;
    println!("[usbd] iphone {serial}: its network {iface} is on the bridge");
    Ok(iap2_usbmux::open_stream(serial).await?)
}

async fn relay_iphone(usb: impl AsyncRead + AsyncWrite, host: TcpStream) -> io::Result<()> {
    let mut host = tokio::net::TcpStream::from_std(host)?;
    host.set_zero_linger()?;
    host.write_all(usb_phone::started_line().as_bytes()).await?;
    let (mut from_phone, mut to_phone) = tokio::io::split(usb);
    let (mut from_host, mut to_host) = host.split();
    tokio::select! {
        ended = tokio::io::copy(&mut from_phone, &mut to_host) => ended.map(drop),
        ended = iap2_usbmux::copy_packets(&mut from_host, &mut to_phone) => ended,
    }
}

async fn refuse(host: TcpStream, why: &str) -> io::Result<()> {
    let mut host = tokio::net::TcpStream::from_std(host)?;
    host.write_all(usb_phone::refused_line(why).as_bytes())
        .await
}

async fn serve(
    host: Option<TcpStream>,
    io: UsbStream,
    label: String,
    cancel: Arc<Notify>,
) -> Option<End> {
    if let Some(host) = host {
        println!("[usbd] {label}: handed to the host");
        if let Err(e) = relay(io, host, &cancel).await {
            eprintln!("[usbd] {label}: {e}");
        }
        println!("[usbd] {label}: session over");
    }
    Some(End {
        parked: false,
        running: true,
    })
}

async fn relay(
    io: impl AsyncRead + AsyncWrite,
    host: TcpStream,
    cancel: &Notify,
) -> io::Result<()> {
    let mut host = tokio::net::TcpStream::from_std(host)?;
    host.set_zero_linger()?;
    host.write_all(usb_phone::started_line().as_bytes()).await?;
    let (mut from_phone, mut to_phone) = tokio::io::split(io);
    let (mut from_host, mut to_host) = host.split();
    let down = async {
        let copied = tokio::io::copy(&mut from_host, &mut to_phone).await;
        let _ = to_phone.shutdown().await;
        tokio::time::sleep(LAST_WORDS).await;
        copied
    };
    tokio::select! {
        ended = tokio::io::copy(&mut from_phone, &mut to_host) => ended.map(drop),
        ended = down => ended.map(drop),
        _ = cancel.notified() => Ok(()),
    }
}

async fn watch_port(seen: watch::Sender<Vec<Phone>>) {
    let mut here = Vec::new();
    hotplug::watch("usbd", |event| {
        match event {
            Event::Present(info) | Event::Arrived(info) => {
                let Some(kind) = kind(&info) else { return };
                let phone = Phone::new(kind, info.serial_number().unwrap_or(""));
                println!("[usbd] {} {} on the port", phone.kind, phone.serial);
                here.push((info.id(), phone));
            }
            Event::Left(id) => here.retain(|(at, _)| *at != id),
            Event::Listed => {}
        }
        seen.send_replace(here.iter().map(|(_, phone)| phone.clone()).collect());
    })
    .await;
}

fn kind(info: &DeviceInfo) -> Option<&'static str> {
    if info.vendor_id() == APPLE_VID && IPHONE_PIDS.contains(&info.product_id()) {
        Some(IPHONE)
    } else if livi_aoap::is_phone(info) {
        Some(ANDROID)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let host = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(true).unwrap();
        (host, stream)
    }

    async fn said(host: &mut tokio::net::TcpStream) -> String {
        let mut line = Vec::new();
        while line.last() != Some(&b'\n') {
            line.push(host.read_u8().await.unwrap());
        }
        String::from_utf8(line).unwrap()
    }

    fn listening(host: TcpStream) -> tokio::net::TcpStream {
        host.set_nonblocking(true).unwrap();
        tokio::net::TcpStream::from_std(host).unwrap()
    }

    #[tokio::test]
    async fn an_unplugged_phone_resets_the_host_connection() {
        let (mut host, stream) = pair();
        let (usb, phone) = tokio::io::duplex(64);
        drop(phone);
        relay(usb, stream, &Notify::new()).await.unwrap();
        let ended = host.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(ended.kind(), io::ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn the_host_hears_of_every_change() {
        let (host, stream) = pair();
        let mut host = listening(host);
        let (seen, phones) = watch::channel(vec![Phone::new(IPHONE, "1")]);
        tokio::spawn(list(phones, stream));
        assert_eq!(said(&mut host).await, "phones\tiphone 1\n");
        seen.send_replace(vec![]);
        assert_eq!(said(&mut host).await, "phones\n");
    }

    #[tokio::test]
    async fn an_iphone_that_left_is_refused() {
        let (host, stream) = pair();
        let mut host = listening(host);
        let port = Port {
            phones: watch::channel(vec![]).1,
            android: Control::on_request(),
            asked: Arc::default(),
            iphones: Arc::default(),
        };
        start(port, Phone::new(IPHONE, "1"), stream).await.unwrap();
        assert_eq!(said(&mut host).await, "refused iphone 1 not found\n");
    }
}

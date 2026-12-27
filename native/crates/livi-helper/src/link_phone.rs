// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use livi_aa::dongle;
use livi_core_proto::aa_events::AaTransport;
use livi_helper_stack::livi_sock::Broadcaster;
use livi_net::port;
use livi_net::usb_phone::{self, ANDROID, Command, IPHONE, Phone, STARTED};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::link::LinkPresence;
use crate::wired::{LinkEnd, Wired};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const START_TIMEOUT: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_secs(5);
const UNLISTED: Duration = Duration::from_secs(3);
const COMES_BACK: Duration = Duration::from_secs(5);

pub struct AndroidAuto {
    pub control: dongle::Control,
    pub sessions: PathBuf,
    pub events: Broadcaster,
}

#[derive(Debug, PartialEq)]
enum End {
    Over,
    Closed,
    Refused,
}

#[derive(Default)]
struct Phones {
    here: Vec<Phone>,
    running: HashSet<String>,
    left_alone: HashMap<String, Instant>,
}

impl Phones {
    fn listed(&mut self, now: Vec<Phone>) -> Vec<Phone> {
        for phone in now.iter().filter(|p| !self.here.contains(p)) {
            println!("[link-usb] {} phone {}", phone.kind, phone.serial);
            if self
                .left_alone
                .get(&phone.serial)
                .is_some_and(|until| Instant::now() >= *until)
            {
                self.left_alone.remove(&phone.serial);
            }
        }
        let before = std::mem::replace(&mut self.here, now);
        before
            .into_iter()
            .filter(|p| !self.here.contains(p))
            .collect()
    }

    fn ended(&mut self, serial: &str, end: &End) {
        self.running.remove(serial);
        let until = match end {
            End::Over => return,
            End::Closed => Instant::now() + COMES_BACK,
            End::Refused => Instant::now(),
        };
        self.left_alone.insert(serial.to_owned(), until);
    }

    fn take_due(&mut self) -> Vec<Phone> {
        let due: Vec<Phone> = self
            .here
            .iter()
            .filter(|p| [ANDROID, IPHONE].contains(&p.kind.as_str()))
            .filter(|p| !self.running.contains(&p.serial))
            .filter(|p| !self.left_alone.contains_key(&p.serial))
            .cloned()
            .collect();
        self.running.extend(due.iter().map(|p| p.serial.clone()));
        due
    }
}

struct Stacks {
    aa: AndroidAuto,
    carplay: Wired,
}

impl Stacks {
    fn left(&self, phones: Vec<Phone>) {
        for phone in phones.iter().filter(|p| p.kind == IPHONE) {
            self.carplay.left_link(&phone.serial);
        }
    }

    async fn run(&self, phone: &Phone) -> io::Result<End> {
        if phone.kind == IPHONE {
            iphone(&self.carplay, phone).await
        } else {
            android(&self.aa, phone).await
        }
    }
}

pub async fn watch(link: Arc<LinkPresence>, aa: AndroidAuto, carplay: Wired) {
    let stacks = Arc::new(Stacks { aa, carplay });
    let mut phones = Phones::default();
    let mut told = false;
    loop {
        link.wait_until(true).await;
        let ended = tokio::select! {
            ended = follow(&stacks, &mut phones, &mut told) => ended,
            _ = link.wait_until(false) => {
                stacks.left(phones.listed(Vec::new()));
                phones = Phones::default();
                told = false;
                continue;
            }
        };
        phones.running.clear();
        stacks.left(phones.listed(Vec::new()));
        if let Err(e) = ended
            && e.kind() != io::ErrorKind::ConnectionRefused
        {
            eprintln!("[link-usb] {e}");
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn follow(stacks: &Arc<Stacks>, phones: &mut Phones, told: &mut bool) -> io::Result<()> {
    let list = say(&Command::List).await?;
    if !std::mem::replace(told, true) {
        println!("[link-usb] the LIVI Link reports phones on its USB port");
    }
    let (tx, mut lines) = tokio::sync::mpsc::channel(4);
    let mut tasks = JoinSet::new();
    let mut sessions = JoinSet::new();
    tasks.spawn(read_lines(list, tx));
    loop {
        tokio::select! {
            line = lines.recv() => {
                let line = line.ok_or(io::ErrorKind::UnexpectedEof)??;
                let now = usb_phone::phones(&line).ok_or_else(|| invalid(&line))?;
                stacks.left(phones.listed(now));
            }
            Some(done) = sessions.join_next() => {
                let (serial, end): (String, End) = done.map_err(io::Error::other)?;
                phones.ended(&serial, &end);
            }
        }
        for phone in phones.take_due() {
            let stacks = stacks.clone();
            sessions.spawn(async move {
                let end = match stacks.run(&phone).await {
                    Ok(end) => end,
                    Err(e) => {
                        eprintln!("[link-usb] {}: {e}", phone.serial);
                        tokio::time::sleep(RETRY).await;
                        End::Over
                    }
                };
                (phone.serial, end)
            });
        }
    }
}

async fn read_lines(
    mut list: impl AsyncRead + Unpin,
    tx: tokio::sync::mpsc::Sender<io::Result<String>>,
) {
    loop {
        let line = read_line(&mut list).await;
        let last = line.is_err();
        if tx.send(line).await.is_err() || last {
            return;
        }
    }
}

async fn say(command: &Command) -> io::Result<dongle::Stream> {
    let mut stream = livi_link_host::link::connect_async(port::USB_PHONE, CONNECT_TIMEOUT).await?;
    livi_aa::server::tune(&stream)?;
    stream.write_all(command.to_line().as_bytes()).await?;
    Ok(stream)
}

enum Answer {
    Started(dongle::Stream),
    Refused(String),
    Left,
}

async fn start(phone: &Phone) -> io::Result<Answer> {
    let mut stream = say(&Command::Start(phone.clone())).await?;
    let line = match tokio::time::timeout(START_TIMEOUT, read_line(&mut stream)).await? {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Answer::Left),
        line => line?,
    };
    if let Some(why) = usb_phone::refused(&line) {
        return Ok(Answer::Refused(why.to_owned()));
    }
    if line != STARTED {
        return Err(invalid(&line));
    }
    Ok(Answer::Started(stream))
}

async fn iphone(carplay: &Wired, phone: &Phone) -> io::Result<End> {
    match start(phone).await? {
        Answer::Started(stream) => {
            let began = Instant::now();
            let end = carplay
                .over_link(&phone.serial, stream)
                .await
                .map_err(io::Error::other)?;
            match end {
                LinkEnd::Phone => tokio::time::sleep(UNLISTED).await,
                LinkEnd::Session if began.elapsed() < RETRY => tokio::time::sleep(RETRY).await,
                LinkEnd::Session => {}
            }
            Ok(End::Over)
        }
        Answer::Refused(why) => Err(io::Error::other(why)),
        Answer::Left => Ok(End::Over),
    }
}

async fn android(aa: &AndroidAuto, phone: &Phone) -> io::Result<End> {
    aa.events.subscribed().await;
    let stream = match start(phone).await? {
        Answer::Started(stream) => stream,
        Answer::Refused(why) => {
            eprintln!("[link-usb] {}: {why}", phone.serial);
            return Ok(End::Refused);
        }
        Answer::Left => return Ok(End::Over),
    };
    let closed_here = dongle::session(
        stream,
        &phone.serial,
        &aa.control,
        &aa.sessions,
        |socket, peer, serial| {
            crate::aa::announce_session(&aa.events, socket, peer, AaTransport::Usb, Some(serial))
        },
    )
    .await;
    Ok(if closed_here { End::Closed } else { End::Over })
}

fn invalid(line: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the dongle says {line:?}"),
    )
}

async fn read_line(io: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let mut line = Vec::new();
    loop {
        match io.read_u8().await? {
            b'\n' => return Ok(String::from_utf8_lossy(&line).into_owned()),
            _ if line.len() >= usb_phone::LINE_MAX => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
            byte => line.push(byte),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_ends_before_what_the_phone_sends() {
        let mut wire: &[u8] = b"started\n\x00\x03";
        assert_eq!(read_line(&mut wire).await.unwrap(), "started");
        assert_eq!(wire, b"\x00\x03");
    }

    #[tokio::test]
    async fn an_endless_line_is_refused() {
        let wire = vec![b'a'; usb_phone::LINE_MAX + 1];
        assert!(read_line(&mut wire.as_slice()).await.is_err());
    }

    fn pixel() -> Vec<Phone> {
        vec![Phone::new(ANDROID, "P")]
    }

    #[test]
    fn a_phone_starts_once_and_again_after_its_session() {
        let mut phones = Phones::default();
        phones.listed(vec![Phone::new(ANDROID, "P"), Phone::new("tablet", "T")]);
        assert_eq!(phones.take_due(), pixel());
        assert!(phones.take_due().is_empty());
        phones.ended("P", &End::Over);
        assert_eq!(phones.take_due(), pixel());
    }

    #[test]
    fn the_phones_that_left_are_named() {
        let mut phones = Phones::default();
        let one = vec![Phone::new(IPHONE, "I")];
        assert!(phones.listed(one.clone()).is_empty());
        assert_eq!(phones.take_due(), one);
        assert_eq!(phones.listed(pixel()), one);
    }

    #[tokio::test(start_paused = true)]
    async fn a_phone_livi_closed_waits_for_a_replug() {
        let mut phones = Phones::default();
        phones.listed(pixel());
        phones.take_due();
        phones.ended("P", &End::Closed);
        phones.listed(vec![]);
        phones.listed(pixel());
        assert!(phones.take_due().is_empty());
        tokio::time::advance(COMES_BACK).await;
        phones.listed(vec![]);
        phones.listed(pixel());
        assert_eq!(phones.take_due(), pixel());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_phone_waits_for_a_replug() {
        let mut phones = Phones::default();
        phones.listed(pixel());
        phones.take_due();
        phones.ended("P", &End::Refused);
        assert!(phones.take_due().is_empty());
        phones.listed(vec![]);
        phones.listed(pixel());
        assert_eq!(phones.take_due(), pixel());
    }
}

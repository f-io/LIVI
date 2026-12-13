// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::net::UnixListener;

use super::*;
use crate::lockdown::tests::{Phone, SERVICE_PORT};

fn dictionary<const N: usize>(fields: [(&str, Value); N]) -> Dictionary {
    fields
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

fn listed(id: u64, transport: &str) -> Value {
    let properties = dictionary([
        ("ConnectionType", transport.into()),
        ("SerialNumber", "test-device".into()),
    ]);
    dictionary([("DeviceID", id.into()), ("Properties", properties.into())]).into()
}

struct FakeMux {
    path: PathBuf,
    record_reads: Arc<AtomicUsize>,
}

impl Drop for FakeMux {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl FakeMux {
    fn start(phone: Arc<Phone>, record: Option<PairRecord>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("livi-mux-{}-{n}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let record_reads = Arc::new(AtomicUsize::new(0));
        let reads = record_reads.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (phone, record, reads) = (phone.clone(), record.clone(), reads.clone());
                tokio::spawn(serve(socket, phone, record, reads));
            }
        });
        Self { path, record_reads }
    }
}

async fn serve(
    mut socket: UnixStream,
    phone: Arc<Phone>,
    record: Option<PairRecord>,
    reads: Arc<AtomicUsize>,
) {
    let Ok(size) = socket.read_u32_le().await else {
        return;
    };
    let mut request = vec![0; size as usize - 4];
    socket.read_exact(&mut request).await.unwrap();
    let request: Dictionary = plist::from_bytes(&request[12..]).unwrap();
    let mut port = None;
    let reply = match request["MessageType"].as_string().unwrap() {
        "ListDevices" => dictionary([(
            "DeviceList",
            Value::Array(vec![
                listed(3, "Network"),
                listed(7, "USB"),
                listed(9, "other"),
            ]),
        )]),
        "Connect" => {
            assert_eq!(request["DeviceID"].as_unsigned_integer(), Some(7));
            let number = request["PortNumber"].as_unsigned_integer().unwrap() as u16;
            port = Some(u16::from_be(number));
            dictionary([("Number", 0.into())])
        }
        "ReadPairRecord" => {
            assert_eq!(request["PairRecordID"].as_string(), Some("test-device"));
            reads.fetch_add(1, Ordering::SeqCst);
            match record {
                Some(record) => {
                    dictionary([("PairRecordData", Value::Data(record.to_xml().unwrap()))])
                }
                None => dictionary([("Number", 2.into())]),
            }
        }
        other => panic!("asked for {other}"),
    };
    let mut xml = Vec::new();
    plist::to_writer_xml(&mut xml, &reply).unwrap();
    for word in [HEADER + xml.len() as u32, XML, PLIST, 0] {
        socket.write_u32_le(word).await.unwrap();
    }
    socket.write_all(&xml).await.unwrap();
    match port {
        Some(LOCKDOWN_PORT) => phone.lockdown(Box::new(socket)).await,
        Some(SERVICE_PORT) => phone.carkit(Box::new(socket)).await,
        Some(port) => panic!("connected to {port}"),
        None => {}
    }
}

async fn stage_of(mux: &FakeMux) -> Stage {
    let device = Device {
        udid: "test-device".into(),
        id: 7,
    };
    match open_at(&mux.path, &device).await {
        Ok(_) => panic!("carkit opened"),
        Err(e) => e.stage,
    }
}

#[tokio::test]
async fn a_trusted_iphone_opens_carkit_over_usb_only() {
    let phone = Phone::new("iPhone17,1");
    let record = phone.trust().await;
    let mux = FakeMux::start(phone, Some(record));
    let devices = Mux::open(&mux.path).await.unwrap().devices().await.unwrap();
    assert_eq!(devices.len(), 1, "wifi and unknown transports stay out");
    let mut carkit = open_at(&mux.path, &devices[0]).await.ok().unwrap();
    carkit.write_all(b"\xff\x55").await.unwrap();
    carkit.flush().await.unwrap();
    let mut echo = [0; 2];
    carkit.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"\xff\x55");
}

#[tokio::test]
async fn untrusted_iphone_reports_pair_record_stage() {
    let mux = FakeMux::start(Phone::new("iPhone17,1"), None);
    assert_eq!(stage_of(&mux).await, Stage::PairRecord);
    assert_eq!(mux.record_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ipad_is_not_treated_as_carplay_phone() {
    let mux = FakeMux::start(Phone::new("iPad16,1"), None);
    assert_eq!(stage_of(&mux).await, Stage::Product);
    assert_eq!(mux.record_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn stalled_io_is_bounded_and_keeps_its_stage() {
    let error = step::<()>(Stage::Carkit, std::future::pending())
        .await
        .unwrap_err();
    assert_eq!(error.stage, Stage::Carkit);
    assert!(error.detail.contains("timed out"));
}

#[tokio::test]
async fn socket_errors_preserve_the_actionable_cause() {
    let error = step::<()>(Stage::Discovery, async {
        Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied").into())
    })
    .await
    .unwrap_err();
    assert_eq!(error.stage, Stage::Discovery);
    assert!(error.detail.contains("permission denied"));
}

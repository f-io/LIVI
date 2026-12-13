// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::future::Future;
use std::path::Path;

use iap2_usbmux::LOCKDOWN_PORT;
use plist::{Dictionary, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::carkit::{LOCKDOWN_SERVICE, STEP_TIMEOUT};
use crate::lockdown::{Fault, Lockdown, Socket, tls};
use crate::pair_record::PairRecord;

const SOCKET: &str = "/var/run/usbmuxd";
const HEADER: u32 = 16;
const XML: u32 = 1;
const PLIST: u32 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Discovery,
    Lockdown,
    Product,
    PairRecord,
    Session,
    Carkit,
    CarkitTls,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeError {
    pub stage: Stage,
    pub detail: String,
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.stage, self.detail)
    }
}

async fn step<T>(
    stage: Stage,
    future: impl Future<Output = Result<T, Fault>>,
) -> Result<T, ProbeError> {
    match tokio::time::timeout(STEP_TIMEOUT, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(ProbeError {
            stage,
            detail: error.to_string(),
        }),
        Err(_) => Err(ProbeError {
            stage,
            detail: "timed out after 5 seconds".into(),
        }),
    }
}

struct Mux(UnixStream);

impl Mux {
    async fn open(path: &Path) -> Result<Self, Fault> {
        Ok(Self(UnixStream::connect(path).await?))
    }

    async fn ask<const N: usize>(
        &mut self,
        request: &str,
        fields: [(&str, Value); N],
    ) -> Result<Dictionary, Fault> {
        let mut message = Dictionary::new();
        message.insert("MessageType".into(), request.into());
        message.insert("ClientVersionString".into(), "LIVI".into());
        message.insert("kLibUSBMuxVersion".into(), 3.into());
        for (name, value) in fields {
            message.insert(name.into(), value);
        }
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &message)?;
        let mut packet = Vec::with_capacity(HEADER as usize + xml.len());
        for word in [HEADER + xml.len() as u32, XML, PLIST, 0] {
            packet.extend(word.to_le_bytes());
        }
        packet.extend(xml);
        self.0.write_all(&packet).await?;

        let size = self.0.read_u32_le().await?;
        let mut reply = vec![0; size.saturating_sub(4) as usize];
        self.0.read_exact(&mut reply).await?;
        let body = reply.get(HEADER as usize - 4..);
        Ok(plist::from_bytes(body.ok_or(Fault::Missing("body"))?)?)
    }

    async fn devices(&mut self) -> Result<Vec<Device>, Fault> {
        let reply = self.ask("ListDevices", []).await?;
        Ok(usb_only(&reply))
    }

    async fn pair_record(&mut self, device: &Device) -> Result<PairRecord, Fault> {
        let udid = device.udid.as_str();
        let reply = self
            .ask("ReadPairRecord", [("PairRecordID", udid.into())])
            .await?;
        reply
            .get("PairRecordData")
            .and_then(Value::as_data)
            .ok_or(Fault::Missing("PairRecordData"))
            .and_then(PairRecord::parse)
    }

    async fn connect(mut self, device: &Device, port: u16) -> Result<Socket, Fault> {
        let reply = self
            .ask(
                "Connect",
                [
                    ("DeviceID", device.id.into()),
                    ("PortNumber", port.to_be().into()),
                ],
            )
            .await?;
        match reply.get("Number").and_then(Value::as_unsigned_integer) {
            Some(0) => Ok(Box::new(self.0)),
            Some(2) => Err(Fault::Refused("usbmuxd: device gone".into())),
            Some(3) => Err(Fault::Refused("usbmuxd: connection refused".into())),
            Some(n) => Err(Fault::Refused(format!("usbmuxd: error {n}"))),
            None => Err(Fault::Missing("Number")),
        }
    }
}

fn usb_only(reply: &Dictionary) -> Vec<Device> {
    let devices = reply.get("DeviceList").and_then(Value::as_array);
    devices
        .into_iter()
        .flatten()
        .filter_map(|device| {
            let device = device.as_dictionary()?;
            let properties = device.get("Properties")?.as_dictionary()?;
            (properties.get("ConnectionType")?.as_string()? == "USB").then_some(Device {
                udid: properties.get("SerialNumber")?.as_string()?.into(),
                id: device.get("DeviceID")?.as_unsigned_integer()?,
            })
        })
        .collect()
}

pub async fn devices() -> Result<Vec<Device>, ProbeError> {
    step(Stage::Discovery, async {
        Mux::open(Path::new(SOCKET)).await?.devices().await
    })
    .await
}

pub async fn open(device: &Device) -> Result<Socket, ProbeError> {
    open_at(Path::new(SOCKET), device).await
}

async fn open_at(mux: &Path, device: &Device) -> Result<Socket, ProbeError> {
    let connect = async |port| Mux::open(mux).await?.connect(device, port).await;
    let mut lockdown = Lockdown::new(step(Stage::Lockdown, connect(LOCKDOWN_PORT)).await?);
    let product = step(Stage::Product, lockdown.value("ProductType")).await?;
    if !product.as_string().is_some_and(|s| s.starts_with("iPhone")) {
        return Err(ProbeError {
            stage: Stage::Product,
            detail: "USB device is not an iPhone".into(),
        });
    }
    let record = step(Stage::PairRecord, async {
        Mux::open(mux).await?.pair_record(device).await
    })
    .await?;
    let mut lockdown = step(Stage::Session, lockdown.start_session(&record)).await?;
    let (port, ssl) = step(Stage::Carkit, lockdown.start_service(LOCKDOWN_SERVICE)).await?;
    let socket = step(Stage::Carkit, connect(port)).await?;
    if !ssl {
        return Ok(socket);
    }
    step(Stage::CarkitTls, tls(socket, &record)).await
}

#[cfg(test)]
mod tests;

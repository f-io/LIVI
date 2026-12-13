// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iap2_usbmux::{LOCKDOWN_PORT, MuxDevice, short};

use crate::Error;
use crate::lockdown::{Fault, Lockdown, Socket, tls};
use crate::pair_record::PairRecord;

pub(crate) const LOCKDOWN_SERVICE: &str = "com.apple.carkit.service";
pub(crate) const STEP_TIMEOUT: Duration = Duration::from_secs(5);

fn pair_record_path(store: &Path, serial: &str) -> Option<PathBuf> {
    let dashed = if serial.len() == 24 && !serial.contains('-') {
        format!("{}-{}", &serial[..8], &serial[8..])
    } else {
        serial.to_string()
    };
    for name in [
        dashed.clone(),
        dashed.to_uppercase(),
        serial.to_string(),
        serial.to_uppercase(),
    ] {
        let p = store.join(format!("{name}.plist"));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn record_file(store: &Path, serial: &str) -> PathBuf {
    let name = if serial.len() == 24 && !serial.contains('-') {
        format!("{}-{}", &serial[..8], &serial[8..])
    } else {
        serial.to_string()
    };
    store.join(format!("{name}.plist"))
}

fn system_buid(store: &Path) -> String {
    let path = store.join("SystemConfiguration.plist");
    plist::Value::from_file(&path)
        .ok()
        .and_then(|v| v.as_dictionary().and_then(|d| d.get("SystemBUID").cloned()))
        .and_then(|v| v.into_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string().to_uppercase())
}

fn save_pair_record(store: &Path, serial: &str, record: &PairRecord) -> Result<(), Error> {
    let bytes = record
        .to_xml()
        .map_err(Error::lockdown("serialize pair record"))?;
    let path = record_file(store, serial);
    std::fs::create_dir_all(store).map_err(Error::Store)?;
    std::fs::write(&path, bytes).map_err(|source| Error::Write {
        path: path.clone(),
        source,
    })?;
    println!("[wired] saved pair record {}", path.display());
    Ok(())
}

async fn connect(dev: &Arc<MuxDevice>, port: u16) -> Result<Socket, Error> {
    Ok(Box::new(dev.host.connect(port).await?))
}

async fn lockdown(dev: &Arc<MuxDevice>) -> Result<Lockdown, Error> {
    Ok(Lockdown::new(connect(dev, LOCKDOWN_PORT).await?))
}

async fn pair_device(dev: &Arc<MuxDevice>, store: &Path) -> Result<PairRecord, Error> {
    let mut lockdown = lockdown(dev).await?;
    let host_id = uuid::Uuid::new_v4().to_string().to_uppercase();
    println!(
        "[wired] {}: pairing — confirm the trust dialog on the phone",
        short(&dev.serial)
    );
    let record = lockdown
        .pair(&host_id, &system_buid(store))
        .await
        .map_err(Error::lockdown("pair"))?;
    save_pair_record(store, &dev.serial, &record)?;
    Ok(record)
}

async fn within<T>(what: &str, future: impl Future<Output = Result<T, Fault>>) -> Result<T, Error> {
    match tokio::time::timeout(STEP_TIMEOUT, future).await {
        Ok(done) => done.map_err(Error::lockdown(what)),
        Err(_) => Err(Error::Timeout(what.into())),
    }
}

async fn session(dev: &Arc<MuxDevice>, store: &Path) -> Result<(PairRecord, Lockdown), Error> {
    let stored = pair_record_path(store, &dev.serial)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|bytes| PairRecord::parse(&bytes).ok());
    if let Some(record) = stored {
        let lockdown = lockdown(dev).await?;
        match within("lockdown session", lockdown.start_session(&record)).await {
            Ok(lockdown) => return Ok((record, lockdown)),
            Err(e @ Error::Lockdown { .. }) => println!(
                "[wired] {}: stored pair record rejected ({e}), re-pairing",
                short(&dev.serial)
            ),
            Err(e) => return Err(e),
        }
    }
    let record = pair_device(dev, store).await?;
    let lockdown = lockdown(dev).await?;
    let lockdown = within("lockdown session", lockdown.start_session(&record)).await?;
    Ok((record, lockdown))
}

pub async fn open_carkit(dev: &Arc<MuxDevice>, store: &Path) -> Result<Socket, Error> {
    let (record, mut lockdown) = session(dev, store).await?;
    let (port, ssl) = within(
        &format!("start {LOCKDOWN_SERVICE}"),
        lockdown.start_service(LOCKDOWN_SERVICE),
    )
    .await?;
    let socket = connect(dev, port).await?;
    if !ssl {
        return Ok(socket);
    }
    within("carkit tls", tls(socket, &record)).await
}

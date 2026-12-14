// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const MOUNTS: &str = "/storage";
const LET_GO: Duration = Duration::from_secs(1);

pub trait Granted: Send + Sync {
    fn roots(&self) -> Vec<(String, String)>;
    fn folders(&self) -> Vec<String> {
        Vec::new()
    }
    fn list(&self, _root: &str, _path: &str) -> Option<Vec<(String, bool)>> {
        None
    }
    fn open(&self, _root: &str, _path: &str) -> Option<OwnedFd> {
        None
    }
}

static GRANTED: OnceLock<Box<dyn Granted>> = OnceLock::new();

pub fn provide(granted: Box<dyn Granted>) {
    let _ = GRANTED.set(granted);
}

#[cfg(target_os = "android")]
pub(crate) fn roots() -> Vec<(PathBuf, String)> {
    let Some(granted) = GRANTED.get() else {
        return Vec::new();
    };
    granted
        .roots()
        .into_iter()
        .filter(|(root, _)| !mounted(root))
        .map(|(root, name)| (Path::new(MOUNTS).join(root), name))
        .collect()
}

#[cfg(target_os = "android")]
pub(crate) fn folders() -> Vec<String> {
    GRANTED.get().map(|g| g.folders()).unwrap_or_default()
}

fn mounted(root: &str) -> bool {
    let volume = root.split(':').next().unwrap_or(root);
    Path::new(MOUNTS).join(volume).is_dir()
}

#[cfg(target_os = "ios")]
pub(crate) fn roots() -> Vec<(PathBuf, String)> {
    let roots = GRANTED.get().map(|g| g.roots()).unwrap_or_default();
    roots
        .into_iter()
        .map(|(root, name)| (PathBuf::from(root), name))
        .collect()
}

fn split(path: &Path) -> Option<(&'static dyn Granted, String, String)> {
    let granted = GRANTED.get()?;
    let rest = path.strip_prefix(MOUNTS).ok()?;
    if rest
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let mut parts = rest.components();
    let root = parts.next()?.as_os_str().to_str()?.to_string();
    if mounted(&root) {
        return None;
    }
    let inner = parts.as_path().to_string_lossy().into_owned();
    Some((granted.as_ref(), root, inner))
}

pub(crate) fn read_dir(dir: &Path) -> Option<Vec<(String, bool)>> {
    if let Some((granted, root, inner)) = split(dir) {
        return granted.list(&root, &inner);
    }
    Some(
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                (kind.is_dir() || kind.is_file())
                    .then(|| (e.file_name().to_string_lossy().into_owned(), kind.is_dir()))
            })
            .collect(),
    )
}

pub(crate) fn canonical(path: &Path) -> Option<PathBuf> {
    match split(path) {
        Some(_) => Some(path.to_path_buf()),
        None => std::fs::canonicalize(path).ok(),
    }
}

pub(crate) struct Opened {
    pub uri: String,
    fd: Option<OwnedFd>,
}

impl Opened {
    pub fn lent(&self) -> bool {
        self.fd.is_some()
    }

    pub fn release(self) {
        if let Some(fd) = self.fd {
            tokio::spawn(async move {
                tokio::time::sleep(LET_GO).await;
                drop(fd);
            });
        }
    }
}

pub(crate) fn open(path: &Path) -> Option<Opened> {
    let Some((granted, root, inner)) = split(path) else {
        return Some(Opened {
            uri: crate::local::file_url(path),
            fd: None,
        });
    };
    let fd = granted.open(&root, &inner)?;
    Some(Opened {
        uri: format!("fd://{}", fd.as_raw_fd()),
        fd: Some(fd),
    })
}

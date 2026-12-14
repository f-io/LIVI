// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeSet;
use std::ffi::{CStr, c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use livi_core::removable::Granted;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{
    NSData, NSString, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};

const DRIVES: &str = "/private/var/mobile/Library/LiveFiles/com.apple.filesystems.userfsd";

static STICK: Mutex<Option<Scope>> = Mutex::new(None);
static ASKED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

pub struct Drive {
    pub path: PathBuf,
    name: String,
}

fn text(field: &[c_char]) -> String {
    // SAFETY: the kernel terminates the strings of a statfs entry.
    let text = unsafe { CStr::from_ptr(field.as_ptr()) };
    text.to_string_lossy().into_owned()
}

fn label(source: &str) -> String {
    NSURL::URLWithString(&NSString::from_str(source))
        .and_then(|url| url.lastPathComponent())
        .map(|name| name.to_string())
        .filter(|name| name != "/")
        .unwrap_or_default()
}

pub fn drives() -> Vec<Drive> {
    // SAFETY: without a buffer the call only counts the mounts.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let mut table = Vec::<libc::statfs>::with_capacity(count.max(0) as usize + 4);
    let size = table.capacity() * size_of::<libc::statfs>();
    // SAFETY: the buffer holds size bytes and the kernel fills the entries it counts.
    unsafe {
        let filled = libc::getfsstat(table.as_mut_ptr(), size as c_int, libc::MNT_NOWAIT);
        table.set_len(filled.max(0) as usize);
    }
    table
        .iter()
        .map(|m| (PathBuf::from(text(&m.f_mntonname)), m))
        .filter(|(path, _)| path.parent() == Some(Path::new(DRIVES)))
        .map(|(path, m)| Drive {
            path,
            name: label(&text(&m.f_mntfromname)),
        })
        .collect()
}

fn asked() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

fn ask(drives: &[Drive]) {
    let mut asked = asked();
    asked.retain(|path| drives.iter().any(|d| d.path == *path));
    for drive in drives {
        if !asked.insert(drive.path.clone()) {
            continue;
        }
        println!("[storage] asking for access to {}", drive.name);
        let path = drive.path.clone();
        let queued = slint::invoke_from_event_loop(move || {
            if !crate::picker::pick_folder() {
                self::asked().remove(&path);
            }
        });
        if queued.is_err() {
            asked.remove(&drive.path);
        }
        return;
    }
}

struct Scope {
    url: Retained<NSURL>,
    path: PathBuf,
}

// SAFETY: NSURL is immutable and may be used from any thread.
unsafe impl Send for Scope {}

impl Scope {
    fn enter(url: Retained<NSURL>) -> Option<Self> {
        let path = PathBuf::from(url.path()?.to_string());
        // SAFETY: balanced by the stop in drop.
        unsafe { url.startAccessingSecurityScopedResource() }.then_some(Self { url, path })
    }

    fn reachable(&self) -> bool {
        std::fs::read_dir(&self.path).is_ok()
    }

    fn save(&self, to: &Path) -> Result<(), String> {
        let data = self
            .url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::empty(),
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
        std::fs::write(to, data.to_vec()).map_err(|e| e.to_string())
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        // SAFETY: enter started the access.
        unsafe { self.url.stopAccessingSecurityScopedResource() };
    }
}

fn stick() -> MutexGuard<'static, Option<Scope>> {
    STICK.lock().unwrap_or_else(|e| e.into_inner())
}

fn bookmark() -> Option<PathBuf> {
    Some(crate::paths::user_data().ok()?.join("usb.bookmark"))
}

fn restore() -> Option<Scope> {
    let file = bookmark()?;
    let data = NSData::from_vec(std::fs::read(&file).ok()?);
    let mut stale = Bool::NO;
    // SAFETY: stale is writable for the call.
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &data,
            NSURLBookmarkResolutionOptions::WithoutUI
                | NSURLBookmarkResolutionOptions::WithoutMounting
                | NSURLBookmarkResolutionOptions::WithoutImplicitStartAccessing,
            None,
            &raw mut stale,
        )
    }
    .ok()?;
    let scope = Scope::enter(url).filter(Scope::reachable)?;
    println!("[storage] reads {} again", scope.path.display());
    if stale.as_bool()
        && let Err(e) = scope.save(&file)
    {
        eprintln!("[storage] the bookmark is not renewed: {e}");
    }
    Some(scope)
}

pub fn keep(url: &NSURL) {
    let Some(scope) = Scope::enter(url.retain()) else {
        eprintln!("[storage] no access to the picked folder");
        return;
    };
    std::thread::spawn(move || {
        println!("[storage] reads {}", scope.path.display());
        let saved = bookmark()
            .ok_or_else(|| "no app container".to_string())
            .and_then(|file| scope.save(&file));
        if let Err(e) = saved {
            eprintln!("[storage] the folder is not remembered: {e}");
        }
        *stick() = Some(scope);
    });
}

pub struct Picked;

impl Granted for Picked {
    fn roots(&self) -> Vec<(String, String)> {
        let mut stick = stick();
        if !stick.as_ref().is_some_and(Scope::reachable) {
            *stick = None;
            *stick = restore();
        }
        let drives = drives();
        if stick.is_none() {
            ask(&drives);
        }
        stick
            .iter()
            .map(|s| {
                let folder = s.path.file_name().unwrap_or_default();
                let name = drives.iter().find(|d| d.path == s.path).map_or_else(
                    || folder.to_string_lossy().into_owned(),
                    |drive| drive.name.clone(),
                );
                (s.path.to_string_lossy().into_owned(), name)
            })
            .collect()
    }
}

// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::state::{Library, Volume, VolumeKind};

use crate::hub::Hub;

const POLL: Duration = Duration::from_secs(2);
const BUDGET: usize = 4096;
const DEPTH: usize = 6;

const AUDIO: [&str; 10] = [
    "mp3", "m4a", "aac", "flac", "ogg", "oga", "opus", "wav", "aif", "aiff",
];
#[cfg(all(feature = "video-files", livi_os))]
const VIDEO: [&str; 4] = ["mp4", "m4v", "mkv", "mov"];
#[cfg(all(feature = "video-files", not(livi_os)))]
const VIDEO: [&str; 6] = ["mp4", "m4v", "mkv", "webm", "mov", "avi"];
#[cfg(not(feature = "video-files"))]
const VIDEO: [&str; 0] = [];

fn ext_in(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|e| list.contains(&e.as_str()))
}

fn audible(path: &Path) -> bool {
    ext_in(path, &AUDIO)
}

pub fn watchable(path: &Path) -> bool {
    ext_in(path, &VIDEO)
}

pub(crate) fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn playable(path: &Path) -> bool {
    audible(path) || watchable(path)
}

fn has_media(root: &Path) -> bool {
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        let Some(read) = crate::removable::read_dir(&dir) else {
            continue;
        };
        for (name, folder) in read {
            seen += 1;
            if seen > BUDGET {
                return false;
            }
            if name.starts_with('.') {
                continue;
            }
            let path = dir.join(&name);
            if folder && depth < DEPTH {
                stack.push((path, depth + 1));
            } else if !folder && playable(&path) {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, PartialEq)]
struct Found {
    kind: VolumeKind,
    name: String,
    path: PathBuf,
    tracks: u32,
    chosen: bool,
    settling: bool,
}

#[cfg(not(target_os = "android"))]
fn user_dir(dirs: &str, var: &str, home: &Path) -> Option<PathBuf> {
    let value = dirs
        .lines()
        .find_map(|l| l.trim().strip_prefix(var)?.strip_prefix('='))?;
    let value = value.trim().trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (path.is_absolute() && path != home).then_some(path)
}

#[cfg(target_os = "android")]
fn local_roots() -> Vec<PathBuf> {
    let shared = Path::new("/storage/self/primary");
    let mut roots = vec![shared.join("Music")];
    if cfg!(feature = "video-files") {
        roots.push(shared.join("Movies"));
    }
    for folder in crate::removable::folders() {
        let path = shared.join(folder);
        if !roots.iter().any(|r| path.starts_with(r)) {
            roots.push(path);
        }
    }
    roots
}

#[cfg(not(target_os = "android"))]
fn local_roots() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let dirs = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
        .join("user-dirs.dirs");
    let dirs = std::fs::read_to_string(dirs).unwrap_or_default();
    let xdg = |var: &str, fallback: &str| {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| user_dir(&dirs, var, &home))
            .unwrap_or_else(|| home.join(fallback))
    };
    let mut roots = vec![xdg("XDG_MUSIC_DIR", "Music")];
    if cfg!(feature = "video-files") {
        roots.push(xdg(
            "XDG_VIDEOS_DIR",
            if cfg!(target_os = "macos") {
                "Movies"
            } else {
                "Videos"
            },
        ));
    }
    roots
}

fn locals() -> Vec<Found> {
    local_roots()
        .into_iter()
        .filter(|p| p.is_dir())
        .map(|path| Found {
            kind: VolumeKind::Local,
            name: String::new(),
            chosen: true,
            path,
            tracks: 0,
            settling: false,
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn mounted() -> Vec<Found> {
    let Ok(read) = std::fs::read_dir("/Volumes") else {
        return Vec::new();
    };
    read.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let path = e.path();
            let (fs, flags) = statfs(&path)?;
            if flags & (libc::MNT_ROOTFS | libc::MNT_DONTBROWSE) as u32 != 0 {
                return None;
            }
            let cd = fs == "cddafs";
            let tracks = if cd {
                std::fs::read_dir(&path)
                    .map(|r| r.flatten().filter(|t| playable(&t.path())).count() as u32)
                    .unwrap_or(0)
            } else {
                0
            };
            Some(Found {
                kind: if cd {
                    VolumeKind::Cd
                } else {
                    VolumeKind::Removable
                },
                name: name(&path),
                path,
                tracks,
                chosen: false,
                settling: false,
            })
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn statfs(path: &Path) -> Option<(String, u32)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: c is a valid NUL-terminated path and st is writable for one statfs.
    if unsafe { libc::statfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statfs returned 0, so it filled st.
    let st = unsafe { st.assume_init() };
    // SAFETY: f_fstypename is NUL-terminated by the kernel.
    let fs = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) };
    Some((fs.to_string_lossy().into_owned(), st.f_flags))
}

#[cfg(target_os = "linux")]
const MOUNT_ROOTS: [&str; 3] = ["/media/", "/run/media/", "/mnt/"];

#[cfg(target_os = "linux")]
fn unescape(field: &str) -> String {
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = b
            .get(i + 1..i + 4)
            .filter(|_| b[i] == b'\\')
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u8::from_str_radix(d, 8).ok());
        match octal {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(target_os = "linux")]
fn removable_mounts(table: &str) -> Vec<PathBuf> {
    table
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(unescape)
        .filter(|m| MOUNT_ROOTS.iter().any(|r| m.starts_with(r)))
        .map(PathBuf::from)
        .collect()
}

#[cfg(target_os = "linux")]
fn mounted() -> Vec<Found> {
    let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    removable_mounts(&table)
        .into_iter()
        .map(|path| Found {
            kind: VolumeKind::Removable,
            name: name(&path),
            path,
            tracks: 0,
            chosen: false,
            settling: false,
        })
        .chain(cd_drives())
        .collect()
}

#[cfg(target_os = "linux")]
fn cd_drives() -> Vec<Found> {
    let Ok(read) = std::fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    read.flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("sr"))
        .map(|n| {
            let path = PathBuf::from(format!("/dev/{n}"));
            let tracks = disc_tracks(&path);
            Found {
                kind: VolumeKind::Cd,
                name: String::new(),
                tracks: tracks.unwrap_or(0),
                settling: tracks.is_none(),
                path,
                chosen: false,
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn disc_tracks(dev: &Path) -> Option<u32> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    const CDROMREADTOCHDR: u32 = 0x5305;
    const CDROM_DRIVE_STATUS: u32 = 0x5326;
    const CDROM_DISC_STATUS: u32 = 0x5327;
    const CDSL_CURRENT: libc::c_int = libc::c_int::MAX;
    const CDS_DRIVE_NOT_READY: libc::c_int = 3;
    const CDS_DISC_OK: libc::c_int = 4;
    const CDS_AUDIO: libc::c_int = 100;
    const CDS_MIXED: libc::c_int = 105;
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(dev)
    else {
        return Some(0);
    };
    let fd = file.as_raw_fd();
    // SAFETY: fd is open for the call, the ioctl takes an int slot selector.
    match unsafe { libc::ioctl(fd, CDROM_DRIVE_STATUS as _, CDSL_CURRENT) } {
        CDS_DISC_OK => {}
        CDS_DRIVE_NOT_READY => return None,
        _ => return Some(0),
    }
    // SAFETY: fd is open, CDROM_DISC_STATUS takes no argument.
    let disc = unsafe { libc::ioctl(fd, CDROM_DISC_STATUS as _, 0) };
    if disc < CDS_AUDIO {
        return None;
    }
    if disc != CDS_AUDIO && disc != CDS_MIXED {
        return Some(0);
    }
    let mut toc = [0u8; 2];
    // SAFETY: toc has the layout of struct cdrom_tochdr (first and last track, one byte each).
    if unsafe { libc::ioctl(fd, CDROMREADTOCHDR as _, toc.as_mut_ptr()) } != 0 {
        return None;
    }
    Some(u32::from(toc[1].saturating_sub(toc[0])) + 1)
}

#[cfg(target_os = "android")]
fn mounted() -> Vec<Found> {
    std::fs::read_dir("/storage")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !matches!(e.file_name().to_str(), Some("emulated" | "self")))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| Found {
            kind: VolumeKind::Removable,
            name: String::new(),
            path: e.path(),
            tracks: 0,
            chosen: false,
            settling: false,
        })
        .chain(granted())
        .collect()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn granted() -> impl Iterator<Item = Found> {
    crate::removable::roots()
        .into_iter()
        .map(|(path, name)| Found {
            kind: VolumeKind::Removable,
            name,
            path,
            tracks: 0,
            chosen: true,
            settling: false,
        })
}

#[cfg(target_os = "ios")]
fn mounted() -> Vec<Found> {
    granted().collect()
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "android",
    target_os = "ios"
)))]
fn mounted() -> Vec<Found> {
    Vec::new()
}

fn volume(f: &Found) -> Volume {
    Volume {
        kind: f.kind,
        name: f.name.clone(),
        path: f.path.to_string_lossy().into_owned(),
        tracks: f.tracks,
        waking: f.settling,
    }
}

#[derive(Clone, Copy)]
struct Wanted {
    local: bool,
    usb: bool,
    cd: bool,
}

impl Wanted {
    fn from(c: &livi_core_proto::config::Config) -> Self {
        Self {
            local: c.source_local,
            usb: c.source_usb,
            cd: c.source_cd,
        }
    }

    fn keeps(self, f: &Found) -> bool {
        match f.kind {
            VolumeKind::Local => self.local,
            VolumeKind::Removable => self.usb,
            VolumeKind::Cd => self.cd,
        }
    }
}

async fn look(known: &mut HashMap<PathBuf, (Found, bool)>, wanted: Wanted) -> Library {
    let found = tokio::task::spawn_blocking(move || {
        let mut all = if wanted.local { locals() } else { Vec::new() };
        if wanted.usb || wanted.cd {
            all.extend(mounted().into_iter().filter(|f| wanted.keeps(f)));
        }
        all
    })
    .await
    .unwrap_or_default();
    let found: Vec<Found> = found
        .into_iter()
        .map(|f| {
            if f.settling {
                known.get(&f.path).map_or(f, |(k, _)| k.clone())
            } else {
                f
            }
        })
        .collect();
    known.retain(|path, _| found.iter().any(|f| f.path == *path));
    let fresh: Vec<Found> = found
        .into_iter()
        .filter(|f| known.get(&f.path).is_none_or(|(k, _)| k != f))
        .collect();
    let scanned = tokio::task::spawn_blocking(move || {
        fresh
            .into_iter()
            .map(|f| {
                let media = f.chosen || f.kind == VolumeKind::Cd || has_media(&f.path);
                (f, media)
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    for (f, media) in scanned {
        known.insert(f.path.clone(), (f, media));
    }
    let mut volumes: Vec<&Found> = known
        .values()
        .filter(|(_, media)| *media)
        .map(|(f, _)| f)
        .collect();
    volumes.sort_by(|a, b| (a.kind as u8, &a.path).cmp(&(b.kind as u8, &b.path)));
    Library {
        volumes: volumes.into_iter().map(volume).collect(),
    }
}

pub async fn run(hub: Arc<Hub>) {
    let mut known = HashMap::new();
    let mut state = hub.watch();
    loop {
        let wanted = Wanted::from(&state.borrow_and_update().config);
        let library = look(&mut known, wanted).await;
        hub.update(|s| s.library = library);
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_dirs_file_names_the_music_folder() {
        let dirs = "# comment\nXDG_MUSIC_DIR=\"$HOME/Musik\"\nXDG_VIDEOS_DIR=\"/data/Filme\"\nXDG_DESKTOP_DIR=\"$HOME/\"\n";
        let home = Path::new("/home/u");
        assert_eq!(
            user_dir(dirs, "XDG_MUSIC_DIR", home),
            Some(PathBuf::from("/home/u/Musik"))
        );
        assert_eq!(
            user_dir(dirs, "XDG_VIDEOS_DIR", home),
            Some(PathBuf::from("/data/Filme"))
        );
        assert_eq!(user_dir(dirs, "XDG_DESKTOP_DIR", home), None);
        assert_eq!(user_dir(dirs, "XDG_PICTURES_DIR", home), None);
    }

    #[test]
    fn only_media_files_are_playable() {
        assert!(playable(Path::new("/a/Song.MP3")));
        assert!(playable(Path::new("1 Audio Track.aiff")));
        assert!(!playable(Path::new("/a/cover.jpg")));
        assert!(!playable(Path::new("/a/mp3")));
        assert_eq!(
            playable(Path::new("clip.mkv")),
            cfg!(feature = "video-files")
        );
    }

    #[test]
    fn a_folder_with_music_deep_inside_has_media() {
        let root = std::env::temp_dir().join(format!("livi-library-{}", std::process::id()));
        let deep = root.join("Artist/Album");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.join("readme.txt"), b"").unwrap();
        assert!(!has_media(&root));
        std::fs::write(deep.join("01.flac"), b"").unwrap();
        assert!(has_media(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn removable_mounts_come_from_the_media_folders() {
        let table = "/dev/root / ext4 rw 0 0\n\
                     /dev/sda1 /media/pi/MY\\040STICK vfat rw 0 0\n\
                     /dev/sdb1 /run/media/u/DATA exfat rw 0 0\n\
                     tmpfs /run tmpfs rw 0 0\n";
        assert_eq!(
            removable_mounts(table),
            vec![
                PathBuf::from("/media/pi/MY STICK"),
                PathBuf::from("/run/media/u/DATA")
            ]
        );
    }
}

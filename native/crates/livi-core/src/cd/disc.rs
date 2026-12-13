// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};

pub const SECTOR: u64 = 2352;
pub const PER_SECOND: u64 = 176_400;
const CHUNK: u64 = 15;

pub struct Track {
    pub len: u64,
    pub name: String,
    at: u64,
    swap: bool,
}

pub struct Disc {
    path: PathBuf,
    files: Vec<PathBuf>,
    pub album: String,
    pub id: Option<String>,
    pub tracks: Vec<Track>,
}

pub struct Reader {
    file: std::fs::File,
    at: u64,
    end: u64,
    skip: usize,
    drive: bool,
    swap: bool,
}

impl Disc {
    pub fn open(path: &Path) -> Option<Self> {
        if path.is_dir() {
            files(path)
        } else {
            toc(path)
        }
    }

    pub fn reader(&self, track: usize, from: u64) -> Option<Reader> {
        let t = self.tracks.get(track)?;
        let from = from.min(t.len);
        if let Some(file) = self.files.get(track) {
            use std::io::{Seek, SeekFrom};
            let mut file = std::fs::File::open(file).ok()?;
            file.seek(SeekFrom::Start(t.at + from)).ok()?;
            return Some(Reader {
                file,
                at: 0,
                end: t.len - from,
                skip: 0,
                drive: false,
                swap: t.swap,
            });
        }
        let file = open_drive(&self.path)?;
        Some(Reader {
            file,
            at: t.at + from / SECTOR,
            end: t.at + t.len / SECTOR,
            skip: (from % SECTOR) as usize,
            drive: true,
            swap: false,
        })
    }

    pub fn eject(&self) {
        eject(&self.path);
    }
}

impl Reader {
    pub fn next(&mut self) -> Option<Vec<u8>> {
        let mut pcm = if self.drive {
            self.read_drive()?
        } else {
            self.read_file()?
        };
        if self.skip > 0 {
            pcm.drain(..self.skip.min(pcm.len()));
            self.skip = 0;
        }
        Some(pcm)
    }

    fn read_file(&mut self) -> Option<Vec<u8>> {
        use std::io::Read;
        let left = self.end.saturating_sub(self.at).min(CHUNK * SECTOR) as usize;
        if left == 0 {
            return None;
        }
        let mut pcm = vec![0u8; left & !3];
        self.file.read_exact(&mut pcm).ok()?;
        self.at += pcm.len() as u64;
        if self.swap {
            for pair in pcm.as_chunks_mut::<2>().0 {
                pair.swap(0, 1);
            }
        }
        Some(pcm)
    }

    #[cfg(target_os = "linux")]
    fn read_drive(&mut self) -> Option<Vec<u8>> {
        use std::os::fd::AsRawFd;
        const CDROMREADAUDIO: u32 = 0x530e;
        #[repr(C)]
        struct ReadAudio {
            lba: i32,
            format: u8,
            frames: i32,
            buf: *mut u8,
        }
        let frames = self.end.saturating_sub(self.at).min(CHUNK);
        if frames == 0 {
            return None;
        }
        let mut pcm = vec![0u8; (frames * SECTOR) as usize];
        let mut ask = ReadAudio {
            lba: self.at as i32,
            format: LBA,
            frames: frames as i32,
            buf: pcm.as_mut_ptr(),
        };
        let fd = self.file.as_raw_fd();
        let read = (0..3).any(|_| {
            // SAFETY: ask has the layout of struct cdrom_read_audio, buf holds frames sectors.
            unsafe { libc::ioctl(fd, CDROMREADAUDIO as _, &mut ask) == 0 }
        });
        if !read {
            eprintln!("[cd] sector {} cannot be read", self.at);
            return None;
        }
        self.at += frames;
        Some(pcm)
    }

    #[cfg(not(target_os = "linux"))]
    fn read_drive(&mut self) -> Option<Vec<u8>> {
        None
    }
}

fn number(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?;
    let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn named(text: &str, unnamed: &str) -> String {
    Some(text.trim())
        .filter(|t| !t.is_empty() && *t != unnamed)
        .unwrap_or_default()
        .to_string()
}

fn title(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    named(
        stem.trim_start_matches(|c: char| c.is_ascii_digit()),
        "Audio Track",
    )
}

fn files(dir: &Path) -> Option<Disc> {
    let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("aiff") || e.eq_ignore_ascii_case("aif"))
        })
        .filter_map(|p| Some((number(&p)?, p)))
        .collect();
    files.sort();
    let (files, tracks): (Vec<PathBuf>, Vec<Track>) = files
        .into_iter()
        .filter_map(|(_, p)| {
            let track = Track {
                name: title(&p),
                ..aiff(&p)?
            };
            Some((p, track))
        })
        .unzip();
    (!tracks.is_empty()).then(|| Disc {
        path: dir.to_path_buf(),
        files,
        album: named(
            dir.file_name().and_then(|n| n.to_str()).unwrap_or_default(),
            "Audio CD",
        ),
        id: toc_id(dir),
        tracks,
    })
}

fn aiff(path: &Path) -> Option<Track> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    let aifc = match &head[8..] {
        b"AIFF" => false,
        b"AIFC" => true,
        _ => return None,
    };
    if &head[..4] != b"FORM" {
        return None;
    }
    let mut swap = true;
    let mut at = 12u64;
    loop {
        let mut chunk = [0u8; 8];
        file.read_exact(&mut chunk).ok()?;
        let size = u64::from(u32::from_be_bytes(chunk[4..].try_into().ok()?));
        if &chunk[..4] == b"COMM" {
            let mut comm = [0u8; 22];
            let n = (size as usize).min(22);
            file.read_exact(&mut comm[..n]).ok()?;
            let pcm16 = comm[..2] == [0, 2] && comm[6..8] == [0, 16];
            swap = match (aifc, &comm[18..22]) {
                (false, _) | (true, b"NONE" | b"twos") => true,
                (true, b"sowt") => false,
                _ => return None,
            };
            if !pcm16 {
                return None;
            }
        }
        if &chunk[..4] == b"SSND" {
            let mut offset = [0u8; 8];
            file.read_exact(&mut offset).ok()?;
            let skip = u64::from(u32::from_be_bytes(offset[..4].try_into().ok()?));
            let len = size.saturating_sub(8 + skip);
            return Some(Track {
                len: len & !3,
                name: String::new(),
                at: at + 16 + skip,
                swap,
            });
        }
        at += 8 + size + (size & 1);
        file.seek(SeekFrom::Start(at)).ok()?;
    }
}

#[cfg(target_os = "linux")]
const LBA: u8 = 1;

#[cfg(target_os = "linux")]
fn open_drive(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()
}

#[cfg(not(target_os = "linux"))]
fn open_drive(_: &Path) -> Option<std::fs::File> {
    None
}

#[cfg(target_os = "macos")]
fn toc_id(dir: &Path) -> Option<String> {
    let toc = plist::Value::from_file(dir.join(".TOC.plist")).ok()?;
    let sessions = toc.as_dictionary()?.get("Sessions")?.as_array()?;
    let number = |v: &plist::Value, key: &str| {
        u32::try_from(v.as_dictionary()?.get(key)?.as_unsigned_integer()?).ok()
    };
    let block = |v: &plist::Value, key: &str| number(v, key)?.checked_sub(super::names::LEAD_IN);
    let mut entries = Vec::new();
    for session in sessions {
        for track in session.as_dictionary()?.get("Track Array")?.as_array()? {
            let data = track.as_dictionary()?.get("Data")?.as_boolean()?;
            entries.push((block(track, "Start Block")?, data));
        }
    }
    entries.push((block(sessions.last()?, "Leadout Block")?, true));
    let first = u8::try_from(number(sessions.first()?, "First Track")?).ok()?;
    id_of(first, &entries)
}

#[cfg(not(target_os = "macos"))]
fn toc_id(_: &Path) -> Option<String> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const DATA_GAP: u32 = 11_400;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn id_of(first: u8, entries: &[(u32, bool)]) -> Option<String> {
    let (leadout, tracks) = entries.split_last()?;
    let audio = tracks.iter().rposition(|t| !t.1)?;
    let leadout = match tracks.get(audio + 1) {
        Some(data) => data.0.checked_sub(DATA_GAP)?,
        None => leadout.0,
    };
    let starts: Vec<u32> = tracks[..=audio].iter().map(|t| t.0).collect();
    let last = first.checked_add(u8::try_from(audio).ok()?)?;
    Some(super::names::disc_id(first, last, leadout, &starts))
}

#[cfg(target_os = "linux")]
fn toc(path: &Path) -> Option<Disc> {
    use std::os::fd::AsRawFd;
    const CDROMREADTOCHDR: u32 = 0x5305;
    const CDROMREADTOCENTRY: u32 = 0x5306;
    const LEADOUT: u8 = 0xaa;
    const DATA: u8 = 0x04;
    #[repr(C)]
    struct Entry {
        track: u8,
        adr_ctrl: u8,
        format: u8,
        lba: i32,
        mode: u8,
    }
    let file = open_drive(path)?;
    let fd = file.as_raw_fd();
    let mut head = [0u8; 2];
    // SAFETY: head has the layout of struct cdrom_tochdr.
    if unsafe { libc::ioctl(fd, CDROMREADTOCHDR as _, head.as_mut_ptr()) } != 0 {
        return None;
    }
    let entries: Vec<(u32, bool)> = (head[0]..=head[1])
        .chain([LEADOUT])
        .map(|track| {
            let mut e = Entry {
                track,
                adr_ctrl: 0,
                format: LBA,
                lba: 0,
                mode: 0,
            };
            // SAFETY: e has the layout of struct cdrom_tocentry.
            let ok = unsafe { libc::ioctl(fd, CDROMREADTOCENTRY as _, &mut e) } == 0;
            ok.then_some((e.lba.max(0) as u32, (e.adr_ctrl >> 4) & DATA != 0))
        })
        .collect::<Option<_>>()?;
    let id = id_of(head[0], &entries);
    let tracks: Vec<Track> = entries
        .windows(2)
        .filter(|w| !w[0].1)
        .map(|w| Track {
            len: u64::from(w[1].0.saturating_sub(w[0].0)) * SECTOR,
            name: String::new(),
            at: u64::from(w[0].0),
            swap: false,
        })
        .collect();
    (!tracks.is_empty()).then(|| Disc {
        path: path.to_path_buf(),
        files: Vec::new(),
        album: String::new(),
        id,
        tracks,
    })
}

#[cfg(not(target_os = "linux"))]
fn toc(_: &Path) -> Option<Disc> {
    None
}

#[cfg(target_os = "linux")]
fn eject(path: &Path) {
    use std::os::fd::AsRawFd;
    const CDROMEJECT: u32 = 0x5309;
    const CDROM_LOCKDOOR: u32 = 0x5329;
    let Some(file) = open_drive(path) else { return };
    let fd = file.as_raw_fd();
    // SAFETY: fd is open, both ioctls take an int or nothing.
    let ejected = unsafe {
        libc::ioctl(fd, CDROM_LOCKDOOR as _, 0);
        libc::ioctl(fd, CDROMEJECT as _, 0) == 0
    };
    if ejected {
        return;
    }
    let busy = std::io::Error::last_os_error();
    if !scsi_eject(path) {
        eprintln!("[cd] {} does not eject: {busy}", path.display());
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct SgIoHdr {
    interface_id: libc::c_int,
    dxfer_direction: libc::c_int,
    cmd_len: u8,
    mx_sb_len: u8,
    iovec_count: u16,
    dxfer_len: u32,
    dxferp: *mut libc::c_void,
    cmdp: *const u8,
    sbp: *mut u8,
    timeout: u32,
    flags: u32,
    pack_id: libc::c_int,
    usr_ptr: *mut libc::c_void,
    status: u8,
    masked_status: u8,
    msg_status: u8,
    sb_len_wr: u8,
    host_status: u16,
    driver_status: u16,
    resid: libc::c_int,
    duration: u32,
    info: u32,
}

#[cfg(target_os = "linux")]
fn scsi_eject(path: &Path) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    const SG_IO: u32 = 0x2285;
    const SG_DXFER_NONE: libc::c_int = -1;
    const ALLOW_REMOVAL: [u8; 6] = [0x1e, 0, 0, 0, 0, 0];
    const LOAD_EJECT: [u8; 6] = [0x1b, 0, 0, 0, 2, 0];
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    let send = |cmd: &[u8; 6]| {
        let mut sense = [0u8; 32];
        let mut hdr = SgIoHdr {
            interface_id: libc::c_int::from(b'S'),
            dxfer_direction: SG_DXFER_NONE,
            cmd_len: 6,
            mx_sb_len: sense.len() as u8,
            iovec_count: 0,
            dxfer_len: 0,
            dxferp: std::ptr::null_mut(),
            cmdp: cmd.as_ptr(),
            sbp: sense.as_mut_ptr(),
            timeout: 10_000,
            flags: 0,
            pack_id: 0,
            usr_ptr: std::ptr::null_mut(),
            status: 0,
            masked_status: 0,
            msg_status: 0,
            sb_len_wr: 0,
            host_status: 0,
            driver_status: 0,
            resid: 0,
            duration: 0,
            info: 0,
        };
        // SAFETY: hdr has the layout of struct sg_io_hdr, cmd and sense outlive the call.
        let sent = unsafe { libc::ioctl(file.as_raw_fd(), SG_IO as _, &mut hdr) } == 0;
        sent && hdr.status == 0 && hdr.host_status == 0 && hdr.driver_status == 0
    };
    send(&ALLOW_REMOVAL) && send(&LOAD_EJECT)
}

#[cfg(target_os = "macos")]
fn eject(path: &Path) {
    let done = std::process::Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(path)
        .output();
    if !done.is_ok_and(|o| o.status.success()) {
        eprintln!("[cd] {} does not eject", path.display());
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn eject(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn aiff_file(dir: &Path, name: &str, frames: u32, sowt: bool) -> PathBuf {
        let mut b = b"FORM\0\0\0\0".to_vec();
        b.extend(if sowt { b"AIFC" } else { b"AIFF" });
        b.extend(b"COMM");
        b.extend(if sowt { 24u32 } else { 18 }.to_be_bytes());
        b.extend([0, 2, 0, 0, 0, 0, 0, 16]);
        b.extend([0u8; 10]);
        if sowt {
            b.extend(b"sowt\0\0");
        }
        b.extend(b"SSND");
        b.extend((8 + frames * 4).to_be_bytes());
        b.extend([0u8; 8]);
        for i in 0..frames * 2 {
            let s = i as i16;
            b.extend(if sowt {
                s.to_le_bytes()
            } else {
                s.to_be_bytes()
            });
        }
        let path = dir.join(name);
        std::fs::write(&path, b).unwrap();
        path
    }

    #[test]
    fn audio_cd_folders_read_as_little_endian_tracks() {
        let dir = std::env::temp_dir().join(format!("livi-cd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        aiff_file(&dir, "10 Audio Track.aiff", 4, true);
        aiff_file(&dir, "2 Audio Track.aiff", 8, false);
        aiff_file(&dir, "11 Moan (Radio Edit).aiff", 2, true);
        let disc = Disc::open(&dir).unwrap();
        assert_eq!(
            disc.tracks.iter().map(|t| t.len).collect::<Vec<_>>(),
            [32, 16, 8]
        );
        let mut r = disc.reader(0, 4).unwrap();
        let pcm = r.next().unwrap();
        assert_eq!(&pcm[..4], &[2, 0, 3, 0]);
        assert_eq!(pcm.len(), 28);
        assert!(r.next().is_none());
        assert_eq!(disc.tracks[0].name, "");
        assert_eq!(disc.tracks[2].name, "Moan (Radio Edit)");
        let pcm = disc.reader(1, 0).unwrap().next().unwrap();
        assert_eq!(&pcm[..4], &[0, 0, 1, 0]);
        assert_eq!(pcm.len(), 16);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mounted_audio_cd_has_its_disc_id() {
        let dir = std::env::temp_dir().join(format!("livi-cd-toc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        aiff_file(&dir, "1 Audio Track.aiff", 4, true);
        assert_eq!(Disc::open(&dir).unwrap().id, None);
        let starts = [
            150, 27_082, 41_358, 65_272, 100_191, 129_205, 166_354, 193_206, 217_678, 243_790,
            268_460, 289_360, 324_724,
        ];
        let tracks: String = starts
            .iter()
            .map(|s| {
                format!(
                    "<dict><key>Data</key><false/><key>Start Block</key><integer>{s}</integer></dict>"
                )
            })
            .collect();
        let toc = format!(
            "<plist version=\"1.0\"><dict><key>Sessions</key><array><dict>\
             <key>First Track</key><integer>1</integer>\
             <key>Leadout Block</key><integer>340672</integer>\
             <key>Track Array</key><array>{tracks}</array>\
             </dict></array></dict></plist>"
        );
        std::fs::write(dir.join(".TOC.plist"), toc).unwrap();
        assert_eq!(
            Disc::open(&dir).unwrap().id.as_deref(),
            Some("AmPb8trJ0v2zElMWv7x2PGGpzeI-")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

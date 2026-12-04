// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use livi_output_proto::UrlStatus;
use livi_output_proto::audio::FileTags;

const OUT_CAPS: &str = "audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved";
const PREROLL: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);

pub type Push = Box<dyn Fn(&[u8]) + Send + Sync>;

#[derive(Default)]
struct Heard {
    ready: bool,
    ended: bool,
    failed: bool,
    tags: FileTags,
    fresh: bool,
}

pub struct FileDecoder {
    playbin: gst::Element,
    heard: Arc<Mutex<Heard>>,
    done: Arc<AtomicBool>,
}

fn sink(push: Push) -> Option<gst::Element> {
    let bin = gst::parse::bin_from_description(
        &format!(
            "audioconvert ! audioresample ! {OUT_CAPS} ! appsink name=pcm sync=true max-buffers=8"
        ),
        true,
    )
    .ok()?;
    let appsink = bin.by_name("pcm")?.downcast::<gst_app::AppSink>().ok()?;
    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
                    push(map.as_slice());
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Some(bin.upcast())
}

impl FileDecoder {
    pub fn open(path: &Path, from: f64, push: Push) -> Option<Self> {
        crate::player::ensure_init();
        let uri = gst::glib::filename_to_uri(path, None)
            .inspect_err(|e| eprintln!("[file] {} has no uri: {e}", path.display()))
            .ok()?;
        let playbin = gst::ElementFactory::make("playbin3")
            .property("uri", uri.as_str())
            .build()
            .inspect_err(|e| eprintln!("[file] no playbin3: {e}"))
            .ok()?;
        playbin.set_property_from_str("flags", "audio");
        playbin.set_property("audio-sink", sink(push)?);
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = Arc::new(AtomicBool::new(false));
        let bus = playbin.bus()?;
        let _ = playbin.set_state(gst::State::Paused);
        let (bin, h, d) = (playbin.clone(), heard.clone(), done.clone());
        std::thread::Builder::new()
            .name("file-decode".into())
            .spawn(move || watch(&bin, &bus, &h, &d, from))
            .ok()?;
        Some(Self {
            playbin,
            heard,
            done,
        })
    }

    pub fn status(&self) -> UrlStatus {
        let h = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        let secs = |t: Option<gst::ClockTime>| t.map(|t| t.nseconds() as f64 / 1e9);
        let duration = secs(self.playbin.query_duration::<gst::ClockTime>());
        UrlStatus {
            position: secs(self.playbin.query_position::<gst::ClockTime>()),
            duration,
            seekable: duration.map(|d| (0.0, d)),
            playing: h.ready && !h.ended && !h.failed,
            ready: h.ready,
            buffered_percent: None,
            ended: h.ended,
            failed: h.failed,
        }
    }
}

impl FileDecoder {
    pub fn take_tags(&self) -> Option<FileTags> {
        let mut h = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut h.fresh).then(|| h.tags.clone())
    }
}

fn set(slot: &mut Option<String>, t: Option<gst::tags::TagValue<&str>>) -> bool {
    let Some(v) = t else { return false };
    let v = v.get();
    if slot.as_deref() == Some(v) {
        return false;
    }
    *slot = Some(v.to_string());
    true
}

fn read_tags(list: &gst::TagListRef, into: &mut FileTags) -> bool {
    let title = set(&mut into.title, list.get::<gst::tags::Title>());
    let artist = set(&mut into.artist, list.get::<gst::tags::Artist>());
    let album = set(&mut into.album, list.get::<gst::tags::Album>());
    let image = into.image.is_none() && {
        let sample = list
            .get::<gst::tags::Image>()
            .or_else(|| list.get::<gst::tags::PreviewImage>());
        into.image = sample.and_then(|s| {
            s.get()
                .buffer()
                .and_then(|b| b.map_readable().ok())
                .map(|m| m.to_vec())
        });
        into.image.is_some()
    };
    title || artist || album || image
}

impl Drop for FileDecoder {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

fn watch(
    playbin: &gst::Element,
    bus: &gst::Bus,
    heard: &Mutex<Heard>,
    done: &AtomicBool,
    from: f64,
) {
    let lock = || heard.lock().unwrap_or_else(|e| e.into_inner());
    let (prerolled, _, _) = playbin.state(gst::ClockTime::from_nseconds(PREROLL.as_nanos() as u64));
    if done.load(Ordering::Relaxed) {
        return;
    }
    if prerolled.is_err() {
        lock().failed = true;
    } else {
        if from > 0.0 {
            let _ = playbin.seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                gst::ClockTime::from_nseconds((from * 1e9) as u64),
            );
        }
        lock().ready = true;
        let _ = playbin.set_state(gst::State::Playing);
    }
    while !done.load(Ordering::Relaxed) {
        let Some(msg) = bus.timed_pop(gst::ClockTime::from_nseconds(POLL.as_nanos() as u64)) else {
            continue;
        };
        match msg.view() {
            gst::MessageView::Eos(_) => lock().ended = true,
            gst::MessageView::Tag(t) => {
                let mut h = lock();
                if read_tags(&t.tags(), &mut h.tags) {
                    h.fresh = true;
                }
            }
            gst::MessageView::Error(e) => {
                eprintln!("[file] {}", e.error());
                lock().failed = true;
            }
            _ => {}
        }
    }
}

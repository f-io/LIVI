// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::{Arc, Mutex};

use gstreamer as gst;
use gstreamer::prelude::*;
use livi_output_proto::audio::FileTags;
use livi_output_proto::tracks::{Pick, TrackKind, Tracks};
use livi_output_proto::{UrlStatus, VideoCodec};

use crate::Say;
use crate::tracks::{Caption, Chooser};

const PICKED_RANK: i32 = 1024;
const STILL: &str = "videoconvert ! videoscale ! video/x-raw,width=480,pixel-aspect-ratio=1/1 ! jpegenc ! appsink name=still sync=false max-buffers=1";
const STILL_WAIT: gst::ClockTime = gst::ClockTime::from_seconds(3);

pub struct UrlPlayer {
    playbin: gst::Element,
    heard: Arc<Mutex<Heard>>,
    caption: Arc<Mutex<Caption>>,
    view: crate::WindowView,
    say: Say,
}

#[derive(Default)]
struct Heard {
    buffered_percent: Option<u8>,
    ended: bool,
    failed: bool,
    hold: Hold,
    start_at: Option<f64>,
    next_seek: Option<f64>,
    seeking: bool,
    tracks: Chooser,
    tags: FileTags,
    cover: bool,
    fresh: bool,
}

#[derive(Debug, Default)]
struct Hold {
    wanted: bool,
    filling: bool,
}

impl Hold {
    fn state(&self) -> gst::State {
        if self.wanted && !self.filling {
            gst::State::Playing
        } else {
            gst::State::Paused
        }
    }

    fn rejoins(&mut self, playing: bool, live: bool) -> bool {
        let rejoin = playing && !self.wanted && live;
        if rejoin {
            self.filling = false;
        }
        rejoin
    }

    fn buffering(&mut self, percent: i32) -> Option<gst::State> {
        let filling = percent < 100;
        if filling == self.filling {
            return None;
        }
        self.filling = filling;
        self.wanted.then(|| self.state())
    }
}

impl UrlPlayer {
    pub fn new(plane: u32, url: &str, audio_device: &str, window: usize, say: Say) -> Option<Self> {
        crate::ensure_init();
        prefer_our_decoders();
        let playbin = gst::ElementFactory::make("playbin3")
            .property("uri", url)
            .build()
            .inspect_err(|e| say(&format!("[gst_video] no playbin3: {e}")))
            .ok()?;
        playbin.set_property_from_str("flags", &flags(url));
        let video = video_sink(&say)?;
        if cfg!(livi_os) {
            video.set_property("sync", true);
        }
        let view = crate::WindowView::new();
        view.attach(window, crate::RANK_URL, Some(&video));
        let heard = Arc::new(Mutex::new(Heard::default()));
        playbin.set_property("video-sink", video);
        if let Some(sink) = audio_sink(audio_device) {
            playbin.set_property("audio-sink", sink);
        }
        let caption = Arc::new(Mutex::new(Caption::default()));
        if let Some(sink) = caption_sink(&caption) {
            playbin.set_property("text-sink", sink);
        }
        let decoders = say.clone();
        playbin.connect("element-setup", false, move |args| {
            if let Some(element) = args.get(1).and_then(|a| a.get::<gst::Element>().ok()) {
                watch_decoder(&element, &decoders);
            }
            None
        });
        watch_bus(&playbin, plane, heard.clone(), say.clone());
        say(&format!("[gst_video] playbin3 plays {url}"));
        Some(Self {
            playbin,
            heard,
            caption,
            view,
            say,
        })
    }

    pub fn start(&self) {
        (self.say)("[gst_video] start");
        self.want(true);
    }

    fn want(&self, playing: bool) {
        let state = {
            let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            heard.hold.wanted = playing;
            heard.hold.state()
        };
        let _ = self.playbin.set_state(state);
    }

    pub fn stop(&self) {
        (self.say)("[gst_video] stop, everything it held goes");
        let _ = self.playbin.set_state(gst::State::Null);
        self.view.remove();
    }

    pub fn set_visible(&self, visible: bool) {
        self.view.set_visible(visible);
    }

    pub fn set_content_region(
        &self,
        crop_l: f64,
        crop_t: f64,
        vis_w: f64,
        vis_h: f64,
        tier_w: f64,
        tier_h: f64,
    ) {
        self.view
            .set_region(crop_l, crop_t, vis_w, vis_h, tier_w, tier_h);
    }

    pub fn set_rate(&self, rate: f64) {
        (self.say)(&format!("[gst_video] the phone sets the rate to {rate}"));
        if rate == 0.0 {
            self.keep_still();
        }
        let live = self.playbin.query_duration::<gst::ClockTime>().is_none();
        let rejoin = {
            let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            let rejoin = heard.hold.rejoins(rate > 0.0, live);
            if rejoin {
                heard.buffered_percent = None;
                heard.tracks.starts_over();
            }
            rejoin
        };
        if rejoin {
            (self.say)("[gst_video] live stream resumes, everything held goes, joining it anew");
            let _ = self.playbin.set_state(gst::State::Ready);
        }
        self.want(rate > 0.0);
    }

    pub fn seek(&self, seconds: f64) {
        (self.say)(&format!("[gst_video] the phone seeks to {seconds:.3} s"));
        {
            let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            let (_, state, _) = self.playbin.state(gst::ClockTime::ZERO);
            if !matches!(state, gst::State::Paused | gst::State::Playing) {
                heard.start_at = Some(seconds);
                return;
            }
            heard.next_seek = Some(seconds);
            if heard.seeking || heard.tracks.switching() {
                return;
            }
            heard.seeking = true;
        }
        seek_next(&self.playbin, &self.heard, &self.say);
        self.caption
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn pick_track(&self, kind: TrackKind, pick: Pick) {
        (self.say)(&format!("[gst_video] {kind:?} track {pick:?} wanted"));
        let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        heard.tracks.pick(kind, pick);
        switch_tracks(&self.playbin, &mut heard, &self.say);
    }

    pub fn take_tracks(&self) -> Option<Tracks> {
        let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        heard.tracks.news()
    }

    pub fn take_caption(&self) -> Option<String> {
        let (shown, playing) = {
            let heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            (heard.tracks.captions_shown(), heard.hold.state())
        };
        let now = (playing == gst::State::Playing)
            .then(|| self.playbin.current_running_time())
            .flatten();
        self.caption
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .news(shown, now)
    }

    pub fn set_muted(&self, muted: bool) {
        (self.say)(&format!("[gst_video] the phone sets muted {muted}"));
        self.playbin.set_property("mute", muted);
    }

    pub fn take_tags(&self) -> Option<FileTags> {
        let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut heard.fresh).then(|| heard.tags.clone())
    }

    fn keep_still(&self) {
        {
            let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            if heard.cover {
                heard.fresh = true;
                return;
            }
        }
        let uri = self
            .playbin
            .property::<Option<String>>("uri")
            .unwrap_or_default();
        if !uri.starts_with("file://") {
            return;
        }
        let at = self
            .playbin
            .query_position::<gst::ClockTime>()
            .unwrap_or(gst::ClockTime::ZERO);
        let (heard, say) = (self.heard.clone(), self.say.clone());
        let _ = std::thread::Builder::new()
            .name("video-still".into())
            .spawn(move || match still(&uri, at) {
                Some(still) => {
                    let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
                    heard.tags.image = Some(still);
                    heard.fresh = true;
                }
                None => say("[gst_video] no still of the picture"),
            });
    }

    pub fn status(&self) -> UrlStatus {
        let (_, state, _) = self.playbin.state(gst::ClockTime::ZERO);
        let heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        UrlStatus {
            position: self.playbin.query_position::<gst::ClockTime>().map(seconds),
            duration: self.playbin.query_duration::<gst::ClockTime>().map(seconds),
            seekable: seekable(&self.playbin),
            playing: state == gst::State::Playing,
            ready: matches!(state, gst::State::Paused | gst::State::Playing),
            buffered_percent: heard.buffered_percent,
            ended: heard.ended,
            failed: heard.failed,
        }
    }
}

impl Drop for UrlPlayer {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
        self.view.remove();
    }
}

fn still(uri: &str, at: gst::ClockTime) -> Option<Vec<u8>> {
    let sink = gst::parse::bin_from_description(STILL, true).ok()?;
    let appsink = sink
        .by_name("still")?
        .downcast::<gstreamer_app::AppSink>()
        .ok()?;
    let source = gst::ElementFactory::make("uridecodebin")
        .property("uri", uri)
        .build()
        .ok()?;
    source.connect("autoplug-select", false, move |args| {
        let hardware = args
            .get(3)
            .and_then(|a| a.get::<gst::ElementFactory>().ok())
            .is_some_and(|f| f.has_type(gst::ElementFactoryType::HARDWARE));
        gst::glib::Type::from_name("GstAutoplugSelectResult")
            .and_then(gst::glib::EnumClass::with_type)?
            .to_value(if hardware { 2 } else { 0 })
    });
    let pipeline = gst::Pipeline::new();
    pipeline.add_many([&source, sink.upcast_ref()]).ok()?;
    let (weak_pipeline, video_in) = (pipeline.downgrade(), sink.static_pad("sink")?);
    source.connect_pad_added(move |_, pad| {
        let video = pad
            .current_caps()
            .and_then(|c| c.structure(0).map(|s| s.name().starts_with("video/")))
            .unwrap_or(false);
        if video && !video_in.is_linked() {
            let _ = pad.link(&video_in);
            return;
        }
        let Some(pipeline) = weak_pipeline.upgrade() else {
            return;
        };
        let Ok(drop) = gst::ElementFactory::make("fakesink").build() else {
            return;
        };
        if pipeline.add(&drop).is_ok() {
            let _ = drop.sync_state_with_parent();
            if let Some(into) = drop.static_pad("sink") {
                let _ = pad.link(&into);
            }
        }
    });
    let shot = (|| {
        pipeline.set_state(gst::State::Paused).ok()?;
        pipeline.state(STILL_WAIT).0.ok()?;
        pipeline
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, at)
            .ok()?;
        pipeline.state(STILL_WAIT).0.ok()?;
        let sample = appsink.try_pull_preroll(STILL_WAIT)?;
        let map = sample.buffer()?.map_readable().ok()?;
        Some(map.to_vec())
    })();
    let _ = pipeline.set_state(gst::State::Null);
    shot
}

fn is_file(url: &str) -> bool {
    url.starts_with("file://") || url.starts_with("fd://")
}

fn flags(url: &str) -> String {
    let flags = if is_file(url) {
        "video+audio+text+soft-volume"
    } else {
        "video+audio+text+soft-volume+buffering"
    };
    if cfg!(livi_os) {
        format!("native-video+{flags}")
    } else {
        flags.to_owned()
    }
}

fn prefer_our_decoders() {
    let sw_only = std::env::var_os("LIVI_GST_SWDEC").is_some();
    for codec in [VideoCodec::H264, VideoCodec::H265] {
        let picked = crate::candidates(codec, sw_only)
            .into_iter()
            .find(|n| crate::usable(n));
        if let Some(factory) = picked.and_then(|n| gst::ElementFactory::find(&n)) {
            factory.set_rank(gst::Rank::from(PICKED_RANK));
        }
    }
}

pub(crate) fn video_sink(say: &Say) -> Option<gst::Element> {
    if cfg!(livi_os) {
        return gst::parse::launch(&livi_video::codec::sink_chain(None))
            .inspect_err(|e| say(&format!("[gst_video] no appsink: {e}")))
            .ok();
    }
    if cfg!(any(target_vendor = "apple", target_os = "android")) {
        return gst::ElementFactory::make("glimagesink")
            .build()
            .inspect_err(|e| say(&format!("[gst_video] no glimagesink: {e}")))
            .ok();
    }
    let desc = livi_video::codec::sink_override().unwrap_or_else(|| {
        format!(
            "videoconvert n-threads=0 ! {}",
            livi_video::codec::desktop_sink(None)
        )
    });
    gst::parse::bin_from_description(&desc, true)
        .inspect_err(|e| say(&format!("[gst_video] no video sink {desc}: {e}")))
        .ok()
        .map(|bin| bin.upcast())
}

fn audio_sink(device: &str) -> Option<gst::Element> {
    let (element, device_property) = livi_output_proto::audio::audio_sink();
    let sink = gst::ElementFactory::make(element).build().ok()?;
    if !device.is_empty() {
        sink.set_property(device_property, device);
    }
    Some(sink)
}

fn caption_sink(caption: &Arc<Mutex<Caption>>) -> Option<gst::Element> {
    let sink = gst::ElementFactory::make("appsink")
        .property("async", false)
        .build()
        .ok()?;
    let caption = caption.clone();
    sink.downcast_ref::<gstreamer_app::AppSink>()?
        .set_callbacks(
            gstreamer_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    caption
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .heard(&sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
    Some(sink)
}

fn switch_tracks(playbin: &gst::Element, heard: &mut Heard, say: &Say) {
    let (_, state, _) = playbin.state(gst::ClockTime::ZERO);
    if heard.seeking || state != gst::State::Playing || heard.hold.state() != gst::State::Playing {
        return;
    }
    let Some(ids) = heard.tracks.due() else {
        return;
    };
    say("[gst_video] switching tracks");
    playbin.call_async(move |p| {
        p.send_event(gst::event::SelectStreams::new(
            ids.iter().map(String::as_str),
        ));
    });
}

fn watch_decoder(element: &gst::Element, say: &Say) {
    let Some(factory) = element.factory() else {
        return;
    };
    if factory.has_type(gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO) {
        say(&format!(
            "[gst_video] playbin3 decodes with {}",
            factory.name()
        ));
        crate::install_decoder_probes(element, factory.name().as_str(), say);
    }
}

fn watch_bus(playbin: &gst::Element, plane: u32, shared: Arc<Mutex<Heard>>, say: Say) {
    let Some(bus) = playbin.bus() else { return };
    let player = playbin.downgrade();
    let own_name = playbin.name().to_string();
    bus.set_sync_handler(move |_, msg| {
        crate::name_window(msg, plane);
        let src = msg.src().map(|s| s.name().to_string()).unwrap_or_default();
        let mut heard = shared.lock().unwrap_or_else(|e| e.into_inner());
        match msg.view() {
            gst::MessageView::StateChanged(s) if src == own_name => {
                say(&format!(
                    "[gst_video] playbin3 {:?} to {:?}",
                    s.old(),
                    s.current()
                ));
                let prerolled = s.old() == gst::State::Ready && s.current() == gst::State::Paused;
                if prerolled
                    && let Some(at) = heard.start_at.take()
                    && let Some(playbin) = player.upgrade()
                {
                    heard.seeking = true;
                    let (say, heard) = (say.clone(), shared.clone());
                    playbin.call_async(move |p| {
                        if p.query_duration::<gst::ClockTime>().is_none() {
                            say(&format!("[gst_video] a live stream, {at:.3} s is left out"));
                        } else {
                            say(&format!(
                                "[gst_video] the stream is ready, seeking to {at:.3} s"
                            ));
                            heard
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .next_seek
                                .get_or_insert(at);
                        }
                        seek_next(p, &heard, &say);
                    });
                }
                if s.current() == gst::State::Playing
                    && let Some(playbin) = player.upgrade()
                {
                    switch_tracks(&playbin, &mut heard, &say);
                }
            }
            gst::MessageView::Buffering(b) => {
                let percent = b.percent().clamp(0, 100);
                heard.buffered_percent = u8::try_from(percent).ok();
                if let Some(state) = heard.hold.buffering(percent) {
                    say(&format!(
                        "[gst_video] buffered {percent} %, switching to {state:?}"
                    ));
                    if let Some(playbin) = player.upgrade() {
                        playbin.call_async(move |p| {
                            let _ = p.set_state(state);
                        });
                    }
                }
            }
            gst::MessageView::Error(e) => {
                heard.failed = true;
                say(&format!(
                    "[gst_video] ERROR from {src}: {} | {}",
                    e.error(),
                    e.debug().unwrap_or_default()
                ));
            }
            gst::MessageView::Warning(w) => {
                say(&format!(
                    "[gst_video] WARN from {src}: {} | {}",
                    w.error(),
                    w.debug().unwrap_or_default()
                ));
            }
            gst::MessageView::StreamsSelected(s) => {
                let ids = s
                    .streams()
                    .filter_map(|s| s.stream_id().map(|i| i.to_string()))
                    .collect();
                heard.tracks.selected(ids);
                let Some(playbin) = player.upgrade() else {
                    return gst::BusSyncReply::Drop;
                };
                switch_tracks(&playbin, &mut heard, &say);
                if !heard.seeking && !heard.tracks.switching() && heard.next_seek.is_some() {
                    heard.seeking = true;
                    let (say, heard) = (say.clone(), shared.clone());
                    playbin.call_async(move |p| seek_next(p, &heard, &say));
                }
            }
            gst::MessageView::StreamCollection(c) => {
                heard.tracks.offered(&c.stream_collection());
                for stream in c.stream_collection().iter() {
                    let caps = stream.caps();
                    let what = caps
                        .as_ref()
                        .and_then(|c| c.structure(0))
                        .map(|s| {
                            let size = s.get::<i32>("width").ok().zip(s.get::<i32>("height").ok());
                            let size = size.map(|(w, h)| format!(" {w}x{h}")).unwrap_or_default();
                            format!("{}{size}", s.name())
                        })
                        .unwrap_or_default();
                    say(&format!(
                        "[gst_video] playbin3 stream {:?} {what}",
                        stream.stream_type()
                    ));
                }
            }
            gst::MessageView::Tag(t) => {
                let tags = t.tags();
                if heard.tags.title.is_none()
                    && let Some(title) = tags.get::<gst::tags::Title>()
                {
                    heard.tags.title = Some(title.get().to_string());
                    heard.fresh = true;
                }
                let cover = tags
                    .get::<gst::tags::Image>()
                    .or_else(|| tags.get::<gst::tags::PreviewImage>())
                    .and_then(|s| {
                        s.get()
                            .buffer()
                            .and_then(|b| b.map_readable().ok())
                            .map(|m| m.to_vec())
                    });
                if !heard.cover
                    && let Some(cover) = cover
                {
                    heard.tags.image = Some(cover);
                    heard.cover = true;
                    heard.fresh = true;
                }
            }
            gst::MessageView::Eos(_) => {
                heard.ended = true;
                say("[gst_video] playbin3 reached the end");
            }
            _ => {}
        }
        gst::BusSyncReply::Drop
    });
}

fn seek_next(playbin: &gst::Element, heard: &Mutex<Heard>, say: &Say) {
    let heard = || heard.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let (to, accurate) = {
            let mut heard = heard();
            let Some(to) = heard.next_seek.take() else {
                heard.seeking = false;
                switch_tracks(playbin, &mut heard, say);
                return;
            };
            (to, heard.tracks.switched())
        };
        seek_to(playbin, to, accurate, say);
    }
}

fn seek_to(playbin: &gst::Element, seconds: f64, accurate: bool, say: &Say) {
    let to = gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64);
    let stream = !is_file(
        &playbin
            .property::<Option<String>>("uri")
            .unwrap_or_default(),
    );
    let flags = gst::SeekFlags::FLUSH
        | if accurate || stream {
            gst::SeekFlags::ACCURATE
        } else {
            gst::SeekFlags::KEY_UNIT
        };
    if let Err(e) = playbin.seek_simple(flags, to) {
        say(&format!("[gst_video] seek to {seconds:.1} s failed: {e}"));
    }
}

fn seconds(t: gst::ClockTime) -> f64 {
    t.nseconds() as f64 / 1e9
}

fn seekable(playbin: &gst::Element) -> Option<(f64, f64)> {
    let mut query = gst::query::Seeking::new(gst::Format::Time);
    if !playbin.query(&mut query) {
        return None;
    }
    match query.result() {
        (
            true,
            gst::GenericFormattedValue::Time(Some(start)),
            gst::GenericFormattedValue::Time(Some(end)),
        ) => Some((seconds(start), seconds(end))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_waits_for_a_full_queue_and_only_while_the_phone_wants_it() {
        let mut hold = Hold::default();
        assert_eq!(hold.state(), gst::State::Paused);
        hold.wanted = true;
        assert_eq!(hold.state(), gst::State::Playing);

        assert_eq!(hold.buffering(10), Some(gst::State::Paused));
        assert_eq!(hold.buffering(60), None, "only a change switches");
        assert_eq!(hold.state(), gst::State::Paused);
        assert_eq!(hold.buffering(100), Some(gst::State::Playing));
        assert_eq!(hold.buffering(100), None);

        hold.wanted = false;
        assert_eq!(
            hold.buffering(0),
            None,
            "paused by the phone, nothing to hold"
        );
        assert_eq!(hold.buffering(100), None);
        assert_eq!(hold.state(), gst::State::Paused);

        hold.buffering(30);
        hold.wanted = true;
        assert_eq!(
            hold.state(),
            gst::State::Paused,
            "a play while filling waits for the queue"
        );
        assert_eq!(hold.buffering(100), Some(gst::State::Playing));
    }

    #[test]
    fn only_a_live_stream_resumed_after_a_pause_is_joined_anew() {
        let mut hold = Hold {
            wanted: true,
            filling: false,
        };
        assert!(
            !hold.rejoins(true, true),
            "already playing, nothing ran away"
        );

        hold.wanted = false;
        assert!(!hold.rejoins(false, true), "still paused");
        assert!(
            !hold.rejoins(true, false),
            "a stream with an end waits where it was"
        );

        hold.buffering(20);
        assert!(hold.rejoins(true, true));
        hold.wanted = true;
        assert_eq!(
            hold.state(),
            gst::State::Playing,
            "the old queue no longer holds it back"
        );
    }
}

// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! The audio and subtitle tracks of the video that plays, whichever source it comes from.

use std::sync::Arc;

use livi_core_proto::state::{VideoTrack, VideoTracks};
use livi_media::output::{Output, OutputEvent};
use livi_media::planes::VideoPlane;
use livi_output_proto::PLANE_VIDEO;
use livi_output_proto::tracks::{Pick, Track, TrackKind, Tracks};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::hub::Hub;

pub type TrackAsk = (TrackKind, Pick);

pub async fn run(
    hub: Arc<Hub>,
    gst: Output,
    plane: Arc<VideoPlane>,
    mut asks: mpsc::UnboundedReceiver<TrackAsk>,
) {
    let mut events = gst.subscribe();
    loop {
        tokio::select! {
            ask = asks.recv() => {
                let Some((kind, pick)) = ask else { return };
                plane.pick_track(kind, pick);
            }
            event = events.recv() => match event {
                Ok(OutputEvent::Tracks { plane: PLANE_VIDEO, tracks }) => {
                    let tracks = tracks_of(tracks);
                    hub.update(|s| s.video_tracks = tracks);
                }
                Ok(OutputEvent::Caption { plane: PLANE_VIDEO, text }) => {
                    hub.update(|s| s.video_caption = text);
                }
                Err(RecvError::Closed) => return,
                _ => {}
            },
        }
    }
}

fn tracks_of(tracks: Tracks) -> VideoTracks {
    let list = |all: Vec<Track>| {
        all.into_iter()
            .map(|t| VideoTrack {
                name: t.name,
                language: t.language,
            })
            .collect()
    };
    VideoTracks {
        audio: list(tracks.audio),
        subtitles: list(tracks.subtitles),
        audio_on: tracks.audio_on,
        subtitles_on: tracks.subtitles_on,
    }
}

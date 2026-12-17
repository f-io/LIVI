// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Spoken turn-by-turn guidance prompts, offline TTS dispatch, and voice-command parsing.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, SyncSender};

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

/// Audio guidance verbosity setting cycled from the nav HUD button or voice commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceMode {
    #[default]
    On,
    AlertsOnly,
    Muted,
}

impl VoiceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::AlertsOnly => "alerts",
            Self::Muted => "muted",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::On => "Voice On",
            Self::AlertsOnly => "Alerts Only",
            Self::Muted => "Muted",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "alerts" | "alerts-only" | "alerts_only" | "alert" => Self::AlertsOnly,
            "muted" | "mute" | "off" => Self::Muted,
            _ => Self::On,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::On => Self::AlertsOnly,
            Self::AlertsOnly => Self::Muted,
            Self::Muted => Self::On,
        }
    }

    pub fn should_speak(self, urgency: VoiceUrgency) -> bool {
        match self {
            Self::On => true,
            Self::AlertsOnly => urgency == VoiceUrgency::Alert,
            Self::Muted => false,
        }
    }
}

/// Priority classification used to filter announcements under `VoiceMode::AlertsOnly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceUrgency {
    Routine,
    Alert,
}

/// Structured command recognized from typed/transcribed natural voice input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceIntent {
    NavigateHome,
    NavigateWork,
    NavigateTo(String),
    AddStop(String),
    CancelRoute,
    SetVoiceMode(VoiceMode),
    SetAvoidTolls(bool),
    SetAvoidHighways(bool),
}

const FILLER_PREFIXES: &[&str] = &[
    "hey tesla",
    "ok tesla",
    "hey car",
    "ok car",
    "hey google",
    "please",
    "can you",
    "could you",
];

const ROUTE_SUFFIXES: &[&str] = &[" along the route", " along route", " on the way", " to route"];

fn normalize_utterance(raw: &str) -> String {
    let mut s = raw
        .trim()
        .trim_end_matches(['.', '!', '?', ','])
        .trim()
        .to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(prefix) = FILLER_PREFIXES.iter().find(|p| {
            lower.starts_with(**p)
                && matches!(
                    lower.as_bytes().get(p.len()),
                    None | Some(b' ') | Some(b',') | Some(b':') | Some(b';')
                )
        }) else {
            break;
        };
        s = s[prefix.len()..]
            .trim_start_matches([' ', ',', ':', ';'])
            .to_string();
    }
    s
}

fn strip_route_suffix(query: &str) -> String {
    let mut q = query.trim().to_string();
    let lower = q.to_ascii_lowercase();
    for suffix in ROUTE_SUFFIXES {
        if lower.ends_with(suffix) && q.len() > suffix.len() {
            q.truncate(q.len() - suffix.len());
            break;
        }
    }
    q.trim().to_string()
}

/// Parses a natural-language voice transcript into a structured navigation intent.
pub fn parse_voice_intent(raw: &str) -> Option<VoiceIntent> {
    let cleaned = normalize_utterance(raw);
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();

    match lower.as_str() {
        "cancel" | "cancel route" | "cancel navigation" | "stop navigation" | "stop routing"
        | "end trip" | "end route" | "clear route" | "exit navigation" | "stop" => {
            return Some(VoiceIntent::CancelRoute);
        }
        "mute" | "mute voice" | "mute guidance" | "voice off" | "turn off voice"
        | "silence" | "be quiet" => {
            return Some(VoiceIntent::SetVoiceMode(VoiceMode::Muted));
        }
        "alerts" | "alerts only" | "only alerts" | "alert mode" => {
            return Some(VoiceIntent::SetVoiceMode(VoiceMode::AlertsOnly));
        }
        "unmute" | "voice on" | "turn on voice" | "guidance on" | "unmute voice" => {
            return Some(VoiceIntent::SetVoiceMode(VoiceMode::On));
        }
        "avoid tolls" | "no tolls" | "turn on avoid tolls" => {
            return Some(VoiceIntent::SetAvoidTolls(true));
        }
        "allow tolls" | "enable tolls" | "use tolls" | "tolls ok" => {
            return Some(VoiceIntent::SetAvoidTolls(false));
        }
        "avoid highways" | "no highways" | "avoid freeways" | "no freeways" => {
            return Some(VoiceIntent::SetAvoidHighways(true));
        }
        "allow highways" | "enable highways" | "use highways" => {
            return Some(VoiceIntent::SetAvoidHighways(false));
        }
        "home" | "go home" | "navigate home" | "navigate to home" | "take me home"
        | "drive home" | "route home" | "head home" => {
            return Some(VoiceIntent::NavigateHome);
        }
        "work" | "go to work" | "navigate work" | "navigate to work" | "take me to work"
        | "drive to work" | "route to work" | "head to work" => {
            return Some(VoiceIntent::NavigateWork);
        }
        _ => {}
    }

    const ADD_STOP_PREFIXES: &[&str] = &[
        "add stop at ",
        "add a stop at ",
        "add a stop ",
        "add stop ",
        "stop at ",
        "find along route ",
        "add ",
    ];
    for prefix in ADD_STOP_PREFIXES {
        if lower.starts_with(prefix) {
            let query = strip_route_suffix(&cleaned[prefix.len()..]);
            if !query.is_empty() {
                return Some(VoiceIntent::AddStop(query));
            }
        }
    }

    const NAV_PREFIXES: &[&str] = &[
        "navigate to ",
        "directions to ",
        "take me to ",
        "drive to ",
        "route to ",
        "head to ",
        "go to ",
        "find nearest ",
        "search for ",
        "search ",
        "find ",
    ];
    for prefix in NAV_PREFIXES {
        if lower.starts_with(prefix) {
            let query = strip_route_suffix(&cleaned[prefix.len()..]);
            if query.eq_ignore_ascii_case("home") {
                return Some(VoiceIntent::NavigateHome);
            }
            if query.eq_ignore_ascii_case("work") {
                return Some(VoiceIntent::NavigateWork);
            }
            if !query.is_empty() {
                return Some(VoiceIntent::NavigateTo(query));
            }
        }
    }

    if cleaned.chars().filter(|c| c.is_alphanumeric()).count() >= 2 {
        Some(VoiceIntent::NavigateTo(cleaned))
    } else {
        None
    }
}

fn lower_instruction_lead(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("U-turn") || trimmed.starts_with("I-") || trimmed.starts_with("US-") {
        return trimmed.to_string();
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = first.to_lowercase().to_string();
    out.push_str(chars.as_str());
    out
}

/// Deduplicates spoken distance-threshold maneuver prompts as the vehicle progresses along a step.
#[derive(Debug, Clone, Default)]
pub struct VoicePromptEngine {
    tracked_step_idx: Option<usize>,
    tracked_instruction: String,
    highest_stage: u8,
}

impl VoicePromptEngine {
    pub fn reset(&mut self) {
        self.tracked_step_idx = None;
        self.tracked_instruction.clear();
        self.highest_stage = 0;
    }

    pub fn route_start_prompt(
        &mut self,
        dest_name: &str,
        eta_minutes: u32,
        next_maneuver: &str,
    ) -> (String, VoiceUrgency) {
        self.reset();
        let eta_label = if eta_minutes >= 60 {
            let h = eta_minutes / 60;
            let m = eta_minutes % 60;
            if m == 0 {
                format!("{h} hour")
            } else {
                format!("{h} hour {m} minutes")
            }
        } else {
            format!("{eta_minutes} minutes")
        };
        let lead = if next_maneuver.trim().is_empty() {
            String::new()
        } else {
            format!(". {}", next_maneuver.trim())
        };
        (
            format!("Starting route to {dest_name}, {eta_label}{lead}"),
            VoiceUrgency::Routine,
        )
    }

    pub fn rerouting_prompt(&mut self) -> (String, VoiceUrgency) {
        self.reset();
        ("Recalculating route".to_string(), VoiceUrgency::Alert)
    }

    pub fn waypoint_reached_prompt(&mut self, wp_name: &str) -> (String, VoiceUrgency) {
        self.reset();
        (
            format!("Arrived at stop {wp_name}. Continuing to next stop."),
            VoiceUrgency::Alert,
        )
    }

    pub fn arrived_prompt(&mut self, dest_name: &str) -> (String, VoiceUrgency) {
        self.reset();
        (
            format!("You have arrived at {dest_name}"),
            VoiceUrgency::Alert,
        )
    }

    /// Evaluates whether the current distance to the upcoming maneuver crosses a fresh prompt threshold.
    pub fn evaluate(
        &mut self,
        step_idx: usize,
        turn_dist_m: f64,
        instruction: &str,
        then_instruction: Option<&str>,
        then_step_dist_m: Option<f64>,
    ) -> Option<(String, VoiceUrgency)> {
        let inst = instruction.trim();
        if inst.is_empty() || !turn_dist_m.is_finite() {
            return None;
        }

        if self.tracked_step_idx != Some(step_idx) || self.tracked_instruction != inst {
            self.tracked_step_idx = Some(step_idx);
            self.tracked_instruction = inst.to_string();
            self.highest_stage = 0;
        }

        let (stage, urgency) = if turn_dist_m <= 45.0 {
            (3u8, VoiceUrgency::Alert)
        } else if turn_dist_m <= 170.0 {
            (2u8, VoiceUrgency::Alert)
        } else if turn_dist_m <= 1700.0 {
            (1u8, VoiceUrgency::Routine)
        } else {
            return None;
        };

        if stage <= self.highest_stage {
            return None;
        }
        self.highest_stage = stage;

        let lower_inst = lower_instruction_lead(inst);
        let prompt = match stage {
            3 => {
                if inst.to_ascii_lowercase().contains("arrive") {
                    "You are arriving at your destination".to_string()
                } else {
                    format!("{inst} now")
                }
            }
            2 => {
                let mut base = format!("In 500 feet, {lower_inst}");
                if let (Some(then_txt), Some(then_d)) = (then_instruction, then_step_dist_m) {
                    let trimmed = then_txt.trim();
                    if !trimmed.is_empty() && then_d <= 160.0 {
                        base.push_str(", then ");
                        base.push_str(&lower_instruction_lead(trimmed));
                    }
                }
                base
            }
            _ => {
                let dist_phrase = if turn_dist_m > 1250.0 {
                    "In 1 mile"
                } else if turn_dist_m > 650.0 {
                    "In half a mile"
                } else {
                    "In a quarter mile"
                };
                format!("{dist_phrase}, {lower_inst}")
            }
        };

        Some((prompt, urgency))
    }
}

/// Non-blocking single-slot background TTS speaker.
/// Drops superseded announcements when busy so guidance never lags behind the vehicle.
#[derive(Clone, Default)]
pub struct TtsSpeaker {
    tx: Option<SyncSender<String>>,
}

impl TtsSpeaker {
    pub fn disabled() -> Self {
        Self { tx: None }
    }

    pub fn new() -> Self {
        if cfg!(test) || env_flag_true("GX470_TTS_DISABLE") {
            return Self::disabled();
        }
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        let _ = std::thread::Builder::new()
            .name("gx470-tts".to_string())
            .spawn(move || {
                while let Ok(text) = rx.recv() {
                    dispatch_tts_blocking(&text);
                }
            });
        Self { tx: Some(tx) }
    }

    pub fn speak(&self, text: &str) {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(cleaned.to_string());
        }
    }
}

fn env_flag_true(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

struct MediaDuckGuard {
    #[cfg(not(target_os = "macos"))]
    restore_volume: Option<String>,
}

impl MediaDuckGuard {
    fn acquire() -> Self {
        #[cfg(not(target_os = "macos"))]
        {
            if env_flag_true("GX470_DUCK_MEDIA")
                && let Ok(out) = Command::new("wpctl")
                    .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
                    .stderr(Stdio::null())
                    .output()
                && out.status.success()
            {
                let s = String::from_utf8_lossy(&out.stdout);
                if let Some(num) = s
                    .split_whitespace()
                    .find_map(|tok| tok.parse::<f32>().ok())
                    && num > 0.08
                {
                    let prev = format!("{num:.2}");
                    let ducked = format!("{:.2}", (num * 0.55).max(0.05));
                    if Command::new("wpctl")
                        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &ducked])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|st| st.success())
                    {
                        return Self {
                            restore_volume: Some(prev),
                        };
                    }
                }
            }
            return Self {
                restore_volume: None,
            };
        }
        #[cfg(target_os = "macos")]
        Self {}
    }
}

impl Drop for MediaDuckGuard {
    fn drop(&mut self) {
        #[cfg(not(target_os = "macos"))]
        if let Some(ref prev) = self.restore_volume {
            let _ = Command::new("wpctl")
                .args(["set-volume", "@DEFAULT_AUDIO_SINK@", prev])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn dispatch_tts_blocking(text: &str) {
    let _duck = MediaDuckGuard::acquire();
    if let Ok(model_path) = std::env::var("GX470_PIPER_MODEL") {
        let model = model_path.trim();
        if !model.is_empty() && Path::new(model).exists() && try_piper_aplay(model, text) {
            return;
        }
    }

    #[cfg(target_os = "macos")]
    {
        if Command::new("/usr/bin/say")
            .args(["-r", "190", text])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return;
        }
    }

    for (bin, args) in [
        ("espeak-ng", vec!["-s", "165", text]),
        ("spd-say", vec!["-w", text]),
        ("espeak", vec!["-s", "165", text]),
    ] {
        if Command::new(bin)
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return;
        }
    }
    debug!("TTS skipped (no local speech binary succeeded): {text}");
}

fn try_piper_aplay(model: &str, text: &str) -> bool {
    let Ok(mut piper) = Command::new("piper")
        .args(["--model", model, "--output-raw"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    if let Some(mut stdin) = piper.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(text.as_bytes());
    }

    let Some(piper_out) = piper.stdout.take() else {
        let _ = piper.wait();
        return false;
    };

    let aplay_ok = Command::new("aplay")
        .args(["-q", "-r", "22050", "-f", "S16_LE", "-t", "raw", "-"])
        .stdin(Stdio::from(piper_out))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let piper_ok = piper.wait().is_ok_and(|s| s.success());
    aplay_ok && piper_ok
}

/// Optional offline Pi microphone + Whisper STT hook when `GX470_WHISPER_BIN` & `GX470_WHISPER_MODEL` are configured.
pub async fn capture_whisper_transcript() -> Option<String> {
    let bin = std::env::var("GX470_WHISPER_BIN").ok()?;
    let model = std::env::var("GX470_WHISPER_MODEL").ok()?;
    let bin_trimmed = bin.trim().to_string();
    let model_trimmed = model.trim().to_string();
    if bin_trimmed.is_empty()
        || model_trimmed.is_empty()
        || !Path::new(&model_trimmed).exists()
    {
        return None;
    }

    tokio::task::spawn_blocking(move || capture_whisper_blocking(&bin_trimmed, &model_trimmed))
        .await
        .ok()
        .flatten()
}

fn capture_whisper_blocking(bin: &str, model: &str) -> Option<String> {
    let wav_path = std::env::temp_dir().join("gx470-voice-cmd.wav");
    let wav_str = wav_path.to_str()?;

    let rec_ok = Command::new("arecord")
        .args(["-q", "-d", "4", "-f", "S16_LE", "-r", "16000", "-c", "1", wav_str])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !rec_ok {
        warn!("Voice capture requested but `arecord` failed");
        return None;
    }

    let output = Command::new(bin)
        .args(["-m", model, "-f", wav_str, "-nt"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let _ = std::fs::remove_file(&wav_path);
    if !output.status.success() {
        return None;
    }
    let transcript = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if transcript.is_empty() {
        None
    } else {
        Some(transcript)
    }
}

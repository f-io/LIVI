// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use livi_core_proto::message::MediaControl;
use livi_core_proto::state::{NowPlaying, Player, State};
use livi_cp::stack::AudioKind;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant;

use crate::hub::Hub;
use crate::radio::focus::{Focus, Turn};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    pub media: bool,
    pub speech: bool,
    pub phone: bool,
    pub voice_assistant: bool,
    pub nav_announcing: bool,
}

impl Activity {
    pub fn stream(&mut self, kind: AudioKind, playing: bool) {
        match kind {
            AudioKind::Media => self.media = playing,
            AudioKind::Call => self.phone = playing,
            AudioKind::Speech => self.voice_assistant = playing,
            AudioKind::Alert => {
                self.nav_announcing = playing;
                self.speech = playing;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Radio,
    Line,
    Cd,
    Files,
    Phone,
}

const FADE_MS: u32 = 500;
const FADE_HELD: Duration = Duration::from_millis(600);

const LOCAL: [Kind; 4] = [Kind::Cd, Kind::Files, Kind::Line, Kind::Radio];

fn kind_of(player: Player) -> Option<Kind> {
    match player {
        Player::Cd => Some(Kind::Cd),
        Player::Files => Some(Kind::Files),
        Player::Line => Some(Kind::Line),
        Player::Dab | Player::Fm => Some(Kind::Radio),
        Player::Phone => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Media(MediaControl),
    Stop,
    Duck { level: f64, ramp_ms: u32 },
}

pub type Commands = mpsc::UnboundedReceiver<Command>;

pub async fn next<A, B: From<A>>(
    asks: &mut mpsc::UnboundedReceiver<A>,
    cmds: &mut Commands,
    from: impl Fn(Command) -> Option<B>,
) -> Option<B> {
    loop {
        tokio::select! {
            ask = asks.recv() => return ask.map(B::from),
            Some(cmd) = cmds.recv() => {
                if let Some(ask) = from(cmd) {
                    return Some(ask);
                }
            }
        }
    }
}

pub type Adapter = fn(&State) -> Option<NowPlaying>;

struct Inner {
    players: HashMap<Kind, mpsc::UnboundedSender<Command>>,
    adapters: Vec<(Kind, Adapter)>,
    reports: HashMap<Kind, NowPlaying>,
    phone_playing: bool,
    focus: Focus,
    held: Option<Kind>,
    fading: Option<Instant>,
    duck: f64,
    waiting: Option<(Kind, NowPlaying)>,
    car_last: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            players: HashMap::new(),
            adapters: Vec::new(),
            reports: HashMap::new(),
            phone_playing: false,
            focus: Focus::default(),
            held: None,
            fading: None,
            duck: 1.0,
            waiting: None,
            car_last: false,
        }
    }
}

impl Inner {
    fn send(&self, kind: Kind, cmd: Command) -> bool {
        self.players
            .get(&kind)
            .is_some_and(|tx| tx.send(cmd).is_ok())
    }

    fn let_go(&mut self) {
        self.focus.let_go();
        self.fading = None;
        if let Some(k) = self.held.take() {
            self.fade(k, self.duck);
        }
    }

    fn fade(&self, kind: Kind, level: f64) {
        self.send(
            kind,
            Command::Duck {
                level,
                ramp_ms: FADE_MS,
            },
        );
    }

    fn plays(&self, kind: Kind) -> bool {
        self.reports
            .get(&kind)
            .is_some_and(|n| n.playing == Some(true))
    }

    fn on_air(&self) -> Option<&NowPlaying> {
        LOCAL
            .into_iter()
            .find_map(|k| self.reports.get(&k))
            .or(self.waiting.as_ref().map(|(_, now)| now))
            .or_else(|| self.reports.get(&Kind::Phone))
    }
}

#[derive(Default)]
pub struct Router {
    inner: Mutex<Inner>,
    changed: Notify,
}

impl Router {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn register(&self, kind: Kind) -> Commands {
        let (tx, rx) = mpsc::unbounded_channel();
        self.lock().players.insert(kind, tx);
        rx
    }

    pub fn adapt(&self, kind: Kind, from: Adapter) {
        self.lock().adapters.push((kind, from));
    }

    pub fn wait_for(&self, last: Option<NowPlaying>) {
        let Some(last) = last else { return };
        let Some(kind) = last.player.and_then(kind_of) else {
            return;
        };
        let now = NowPlaying {
            playing: Some(false),
            ..last
        };
        let mut i = self.lock();
        i.waiting = Some((kind, now));
        i.car_last = true;
        drop(i);
        self.changed.notify_one();
    }

    fn waiting(&self) -> Option<Kind> {
        self.lock().waiting.as_ref().map(|(k, _)| *k)
    }

    pub fn waits_for(&self, kind: Kind) -> bool {
        self.waiting() == Some(kind)
    }

    pub fn report(&self, kind: Kind, now: Option<NowPlaying>) {
        let mut i = self.lock();
        if i.reports.get(&kind) == now.as_ref() {
            return;
        }
        match now {
            Some(now) => {
                if kind != Kind::Phone {
                    i.waiting = None;
                }
                i.reports.insert(kind, now)
            }
            None => i.reports.remove(&kind),
        };
        if kind == Kind::Phone {
            let now = i.plays(Kind::Phone);
            let started = now && !i.phone_playing;
            i.phone_playing = now;
            if started {
                i.waiting = None;
                i.car_last = false;
                for k in LOCAL.into_iter().filter(|&k| i.plays(k)) {
                    println!("[media] the phone plays, {k:?} stops");
                    i.send(k, Command::Stop);
                }
            }
        }
        drop(i);
        self.changed.notify_one();
    }

    #[cfg(test)]
    pub fn reported(&self, kind: Kind) -> Option<NowPlaying> {
        self.lock().reports.get(&kind).cloned()
    }

    pub fn phone_plays(&self) -> bool {
        self.lock().phone_playing
    }

    pub fn phone_app(&self) -> Option<NowPlaying> {
        let i = self.lock();
        if !i.car_last {
            return None;
        }
        i.reports.get(&Kind::Phone).cloned()
    }

    pub fn let_go(&self) {
        self.lock().let_go();
    }

    pub fn started(&self, kind: Kind) {
        let mut i = self.lock();
        i.let_go();
        i.car_last = true;
        for k in LOCAL.into_iter().filter(|&k| k != kind) {
            i.send(k, Command::Stop);
        }
        if i.phone_playing {
            println!("[media] {kind:?} plays, the phone pauses");
            i.send(Kind::Phone, Command::Media(MediaControl::Pause));
        }
    }

    pub fn stop_locals(&self) {
        let i = self.lock();
        for k in LOCAL {
            i.send(k, Command::Stop);
        }
    }

    pub fn media(&self, control: MediaControl, s: &State, send: bool) -> bool {
        let target = if s.cd.active {
            Some(Kind::Cd)
        } else if s.files.active {
            Some(Kind::Files)
        } else if s.line.active {
            Some(Kind::Line)
        } else if let Some(kind) = self.waiting() {
            Some(kind)
        } else {
            crate::radio::takes_keys(&s.dab, &s.fm, s.sessions.active).then_some(Kind::Radio)
        };
        let Some(kind) = target else {
            return false;
        };
        let mut i = self.lock();
        if !i.players.contains_key(&kind) {
            return false;
        }
        if send {
            i.let_go();
            i.send(kind, Command::Media(control));
        }
        true
    }

    pub fn duck(&self, level: f64, ramp_ms: u32) {
        let mut i = self.lock();
        i.duck = level;
        for k in LOCAL.into_iter().filter(|&k| i.held != Some(k)) {
            i.send(k, Command::Duck { level, ramp_ms });
        }
    }

    fn refresh(&self, s: &State) {
        let adapters = self.lock().adapters.clone();
        for (kind, from) in adapters {
            self.report(kind, from(s));
        }
    }

    fn on_air_unless(&self, shown: &NowPlaying) -> Option<NowPlaying> {
        let i = self.lock();
        let now = i.on_air();
        (now.unwrap_or(&NowPlaying::default()) != shown).then(|| now.cloned().unwrap_or_default())
    }

    fn follow_activity(&self, now: Activity) {
        let mut i = self.lock();
        let on = LOCAL.into_iter().find(|&k| i.plays(k));
        match i.focus.next(now, on.is_some()) {
            Some(Turn::Pause) => {
                i.held = on;
                if let Some(k) = on {
                    i.fade(k, 0.0);
                    i.fading = Some(Instant::now() + FADE_HELD);
                }
            }
            Some(Turn::Resume) => {
                let paused = i.fading.take().is_none();
                if let Some(k) = i.held.take() {
                    if paused {
                        i.send(k, Command::Media(MediaControl::Play));
                    }
                    i.fade(k, i.duck);
                }
            }
            None => {}
        }
    }

    fn fading(&self) -> Option<Instant> {
        self.lock().fading
    }

    fn faded(&self) {
        let mut i = self.lock();
        if i.fading.take().is_some()
            && let Some(k) = i.held
        {
            i.send(k, Command::Media(MediaControl::Pause));
        }
    }
}

pub async fn run(router: Arc<Router>, hub: Arc<Hub>, mut activity: watch::Receiver<Activity>) {
    let mut state = hub.watch();
    loop {
        let next = {
            let s = state.borrow_and_update();
            router.refresh(&s);
            router.on_air_unless(&s.now_playing)
        };
        if let Some(now) = next {
            hub.update(|s| s.now_playing = now);
        }
        let fading = router.fading();
        tokio::select! {
            () = tokio::time::sleep_until(fading.unwrap_or_else(Instant::now)), if fading.is_some() => {
                router.faded();
            }
            r = state.changed() => if r.is_err() { return },
            r = activity.changed() => {
                if r.is_err() {
                    return;
                }
                let now = *activity.borrow_and_update();
                router.follow_activity(now);
            }
            () = router.changed.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(on: bool) -> Activity {
        Activity {
            phone: on,
            ..Default::default()
        }
    }

    fn fade(level: f64) -> Command {
        Command::Duck {
            level,
            ramp_ms: FADE_MS,
        }
    }

    fn drain(rx: &mut Commands) -> Vec<Command> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn heard(title: &str, playing: bool) -> Option<NowPlaying> {
        Some(NowPlaying {
            title: Some(title.into()),
            playing: Some(playing),
            ..Default::default()
        })
    }

    #[test]
    fn a_starting_player_stops_the_others_and_pauses_the_phone() {
        let r = Router::default();
        let mut radio = r.register(Kind::Radio);
        let mut line = r.register(Kind::Line);
        let mut cd = r.register(Kind::Cd);
        let mut phone = r.register(Kind::Phone);
        r.report(Kind::Phone, heard("song", true));
        r.started(Kind::Cd);
        assert_eq!(drain(&mut radio), [Command::Stop]);
        assert_eq!(drain(&mut line), [Command::Stop]);
        assert!(drain(&mut cd).is_empty());
        assert_eq!(drain(&mut phone), [Command::Media(MediaControl::Pause)]);
    }

    #[test]
    fn the_phone_starting_stops_only_what_plays() {
        let r = Router::default();
        let mut radio = r.register(Kind::Radio);
        let mut cd = r.register(Kind::Cd);
        r.report(Kind::Cd, heard("track", true));
        r.report(Kind::Phone, heard("song", true));
        assert_eq!(drain(&mut cd), [Command::Stop]);
        assert!(drain(&mut radio).is_empty());
        r.report(Kind::Phone, heard("next song", true));
        assert!(drain(&mut cd).is_empty(), "only when it starts");
    }

    #[test]
    fn a_local_player_is_on_air_before_the_phone() {
        let r = Router::default();
        assert_eq!(r.on_air_unless(&NowPlaying::default()), None);
        r.report(Kind::Phone, heard("song", false));
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            heard("song", false)
        );
        r.report(Kind::Radio, heard("station", true));
        r.report(Kind::Cd, heard("track", true));
        let shown = r.on_air_unless(&NowPlaying::default());
        assert_eq!(shown, heard("track", true));
        assert_eq!(r.on_air_unless(&shown.unwrap()), None, "nothing new");
        r.report(Kind::Cd, None);
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            heard("station", true)
        );
    }

    #[test]
    fn adapters_report_from_the_state() {
        let r = Router::default();
        r.adapt(Kind::Cd, |s| {
            s.cd.active.then(|| heard("track", s.cd.playing))?
        });
        let mut s = State::default();
        r.refresh(&s);
        assert_eq!(r.on_air_unless(&NowPlaying::default()), None);
        s.cd.active = true;
        r.refresh(&s);
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            heard("track", false)
        );
    }

    #[test]
    fn the_keys_go_to_the_active_source() {
        let r = Router::default();
        let mut line = r.register(Kind::Line);
        let mut cd = r.register(Kind::Cd);
        let mut s = State::default();
        assert!(!r.media(MediaControl::Next, &s, true));
        s.line.active = true;
        assert!(r.media(MediaControl::Next, &s, false));
        assert!(drain(&mut line).is_empty(), "a key release sends nothing");
        s.cd.active = true;
        assert!(r.media(MediaControl::Next, &s, true));
        assert_eq!(drain(&mut cd), [Command::Media(MediaControl::Next)]);
    }

    #[test]
    fn a_call_holds_the_playing_source_until_it_ends() {
        let r = Router::default();
        let mut cd = r.register(Kind::Cd);
        r.report(Kind::Cd, heard("track", true));
        r.follow_activity(call(true));
        assert_eq!(drain(&mut cd), [fade(0.0)]);
        r.faded();
        assert_eq!(drain(&mut cd), [Command::Media(MediaControl::Pause)]);
        r.report(Kind::Cd, heard("track", false));
        r.follow_activity(call(false));
        assert_eq!(
            drain(&mut cd),
            [Command::Media(MediaControl::Play), fade(1.0)]
        );
    }

    #[test]
    fn a_call_over_before_the_fade_never_pauses() {
        let r = Router::default();
        let mut cd = r.register(Kind::Cd);
        r.report(Kind::Cd, heard("track", true));
        r.follow_activity(call(true));
        r.follow_activity(call(false));
        assert!(r.fading().is_none());
        assert_eq!(drain(&mut cd), [fade(0.0), fade(1.0)]);
    }

    #[test]
    fn a_held_source_comes_back_at_the_level_the_phone_left() {
        let r = Router::default();
        let mut cd = r.register(Kind::Cd);
        r.report(Kind::Cd, heard("track", true));
        r.follow_activity(call(true));
        r.faded();
        drain(&mut cd);
        r.duck(0.2, 500);
        assert!(drain(&mut cd).is_empty(), "a held source stays silent");
        r.follow_activity(call(false));
        assert_eq!(
            drain(&mut cd),
            [Command::Media(MediaControl::Play), fade(0.2)]
        );
    }

    #[test]
    fn choosing_during_a_call_cancels_the_resume() {
        let r = Router::default();
        let mut cd = r.register(Kind::Cd);
        r.report(Kind::Cd, heard("track", true));
        r.follow_activity(call(true));
        r.faded();
        r.let_go();
        r.report(Kind::Cd, heard("track", false));
        r.follow_activity(call(false));
        assert_eq!(
            drain(&mut cd),
            [fade(0.0), Command::Media(MediaControl::Pause), fade(1.0)]
        );
    }

    #[test]
    fn a_duck_reaches_every_local_player() {
        let r = Router::default();
        let mut radio = r.register(Kind::Radio);
        let mut phone = r.register(Kind::Phone);
        r.duck(0.2, 300);
        assert_eq!(
            drain(&mut radio),
            [Command::Duck {
                level: 0.2,
                ramp_ms: 300
            }]
        );
        assert!(drain(&mut phone).is_empty());
    }

    fn last(player: Player) -> Option<NowPlaying> {
        Some(NowPlaying {
            title: Some("last".into()),
            playing: Some(true),
            player: Some(player),
            ..Default::default()
        })
    }

    #[test]
    fn the_last_source_waits_paused_and_takes_the_keys() {
        let r = Router::default();
        let mut cd = r.register(Kind::Cd);
        r.wait_for(last(Player::Cd));
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            heard_as("last", false, Player::Cd)
        );
        assert!(r.media(MediaControl::PlayPause, &State::default(), true));
        assert_eq!(drain(&mut cd), [Command::Media(MediaControl::PlayPause)]);
        r.report(Kind::Phone, heard("song", false));
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            heard_as("last", false, Player::Cd),
            "a paused phone leaves it"
        );
        r.report(Kind::Phone, heard("song", true));
        assert_eq!(r.on_air_unless(&NowPlaying::default()), heard("song", true));
        assert!(!r.waits_for(Kind::Cd), "the phone took over");
    }

    #[test]
    fn the_wait_ends_only_when_another_source_plays() {
        let r = Router::default();
        r.wait_for(last(Player::Phone));
        assert_eq!(
            r.on_air_unless(&NowPlaying::default()),
            None,
            "the phone keeps its own"
        );
        r.wait_for(last(Player::Fm));
        assert!(r.waits_for(Kind::Radio) && !r.waits_for(Kind::Cd));
        r.report(Kind::Radio, None);
        assert!(r.waits_for(Kind::Radio), "nothing played yet");
        r.report(Kind::Cd, heard("track", true));
        assert!(!r.waits_for(Kind::Radio));
        r.report(Kind::Cd, None);
        assert_eq!(r.on_air_unless(&NowPlaying::default()), None);
    }

    #[test]
    fn the_phone_names_its_app_only_after_a_car_source() {
        let r = Router::default();
        let spotify = |playing| {
            Some(NowPlaying {
                app_bundle: Some("com.spotify.client".into()),
                ..heard("song", playing)?
            })
        };
        r.report(Kind::Phone, spotify(false));
        assert!(r.phone_app().is_none());
        r.started(Kind::Cd);
        assert_eq!(
            r.phone_app().and_then(|p| p.app_bundle).as_deref(),
            Some("com.spotify.client")
        );
        r.report(Kind::Phone, spotify(true));
        assert!(r.phone_app().is_none());
    }

    fn heard_as(title: &str, playing: bool, player: Player) -> Option<NowPlaying> {
        Some(NowPlaying {
            player: Some(player),
            ..heard(title, playing)?
        })
    }
}

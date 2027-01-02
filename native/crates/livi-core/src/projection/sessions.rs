// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;
use livi_core_proto::state::{MediaCaps, Player};

impl Projection {
    pub(super) fn upsert(&mut self, link: Link, transport: Transport, device: &Ids) -> u32 {
        let by_identity = self.by_identity(device);
        let steals_wired = by_identity.is_some_and(|i| {
            let s = &self.sessions[i];
            s.link != link && s.transport == Transport::Usb && transport != Transport::Usb
        });
        let found = match by_identity {
            Some(i) if !steals_wired => Some(i),
            _ => self.sessions.iter().position(|s| s.link == link),
        };
        let mut superseded = None;
        let index = match found {
            Some(i) => {
                let s = &mut self.sessions[i];
                if s.link != link && transport == Transport::Usb && s.transport != Transport::Usb {
                    superseded = Some(s.link);
                    s.link = link;
                }
                s.transport = transport;
                s.device.merge(device);
                s.index
            }
            None => {
                let index = self.next_index;
                self.next_index += 1;
                self.sessions
                    .push(Entry::new(index, link, transport, device));
                self.apply_when_idle();
                index
            }
        };
        if let Some(old) = superseded {
            self.tell(old, Do::Close);
        }
        self.changed();
        index
    }

    pub(super) fn wait_for(&mut self, link: Link, transport: Transport, device: &Ids) {
        match self.waiting.iter_mut().find(|s| s.link == link) {
            Some(s) => {
                s.transport = transport;
                s.device.merge(device);
            }
            None => self.waiting.push(Entry::new(0, link, transport, device)),
        }
        self.publish();
    }

    pub(super) fn arrived(&mut self, link: Link, device: &Ids) {
        let Some(i) = self.waiting.iter().position(|s| s.device.overlaps(device)) else {
            return;
        };
        let early = self.waiting.remove(i);
        self.tell(early.link, Do::Close);
        if let Some(s) = self.by_link(link) {
            let mut known = early.device;
            known.merge(&s.device);
            s.device = known;
            s.now_playing = early.now_playing;
            s.navigation = early.navigation;
        }
        self.publish();
    }

    pub(super) fn video_up(&mut self, link: Link) {
        let Some(entry) = self.by_link(link) else {
            return;
        };
        if entry.video {
            return;
        }
        entry.video = true;
        if self.is_active(link) {
            self.publish();
        }
    }

    pub(super) fn main_video_shown(&mut self) {
        if let Some(link) = self.active().map(|s| s.link) {
            self.video_up(link);
        }
    }

    pub(super) fn auto_activate(&mut self, index: u32) {
        if self.active().is_none() {
            self.activate(index);
        }
    }

    pub(super) fn activate(&mut self, index: u32) {
        let Some(target) = self.sessions.iter().position(|s| s.index == index) else {
            return;
        };
        if self.sessions[target].active {
            return;
        }
        let prev = self.sessions.iter().position(|s| s.active);
        let had_prev = prev.is_some();
        if let Some(p) = prev {
            self.sessions[p].active = false;
        }
        self.sessions[target].active = true;
        println!("[core] active session #{index}");
        self.on_active_changed(Some(target), had_prev);
        self.changed();
    }

    pub(super) fn activate_next(&mut self) {
        if self.sessions.len() <= 1 {
            return;
        }
        let pos = self.sessions.iter().position(|s| s.active);
        let next = pos.map_or(0, |p| (p + 1) % self.sessions.len());
        self.activate(self.sessions[next].index);
    }

    pub(super) fn goodbye(&mut self, done: oneshot::Sender<()>) {
        let paging_stopped = self.devices.stop_paging();
        let (ended, sessions_ended) = oneshot::channel();
        let aa = self.aa.clone();
        tokio::spawn(async move {
            paging_stopped.await;
            let _ = sessions_ended.await;
            aa.phones_gone().await;
            let _ = done.send(());
        });
        if self.sessions.is_empty() {
            let _ = ended.send(());
            return;
        }
        println!("[core] goodbye to {} phone(s)", self.sessions.len());
        self.bye = Some(ended);
        for s in &self.sessions {
            self.tell(s.link, Do::PowerDown);
        }
    }

    pub(super) fn close_by_link(&mut self, link: Link) {
        let Some(i) = self.sessions.iter().position(|s| s.link == link) else {
            if let Some(i) = self.waiting.iter().position(|s| s.link == link) {
                self.waiting.remove(i);
                self.publish();
            }
            return;
        };
        let closed = self.sessions.remove(i);
        self.devices.registry.clear_presence(&closed.device);
        if self.sessions.is_empty() {
            self.next_index = 1;
            if let Some(done) = self.bye.take() {
                let _ = done.send(());
            }
            self.apply_when_idle();
        }
        if closed.active {
            match self.sessions.iter().position(|s| !s.active) {
                Some(next) => {
                    self.sessions[next].active = true;
                    println!(
                        "[core] session #{} ends, #{} moves up",
                        closed.index, self.sessions[next].index
                    );
                    self.on_active_changed(Some(next), true);
                }
                None => {
                    println!("[core] session #{} ends, nothing left", closed.index);
                    self.on_active_changed(None, true);
                }
            }
        }
        self.changed();
    }

    pub(super) fn on_active_changed(&mut self, next: Option<usize>, had_prev: bool) {
        self.attention = None;
        self.activity(|a| *a = Activity::default());
        match next {
            Some(i) => {
                if !matches!(self.sessions[i].link, Link::Ap(_)) {
                    self.sessions[i].video = false;
                }
                let (level, ramp) = (self.sessions[i].duck_level, self.sessions[i].duck_ramp_ms);
                self.duck(level, ramp);
                if !had_prev {
                    self.duck_level = 1.0;
                    self.duck_ramp_ms = RAMP_UP_MS;
                }
                self.tell(self.sessions[i].link, Do::Keyframe);
            }
            None => {
                self.plane.dispose();
                self.clusters.dispose();
                self.duck_level = 1.0;
                self.duck_ramp_ms = RAMP_UP_MS;
                self.duck_beside(1.0, RAMP_UP_MS);
            }
        }
    }

    pub(super) fn changed(&mut self) {
        let owner = self.active().map(|s| s.link);
        if owner != self.video_owner {
            if let Some(old) = self.video_owner {
                let heard = matches!(owner, Some(Link::Ap(_)));
                self.tell(
                    old,
                    if heard {
                        Do::ScreenOff
                    } else {
                        Do::VideoActive(false)
                    },
                );
            }
            self.video_owner = owner;
            if let Some(new) = owner {
                self.tell(new, Do::VideoActive(true));
                self.push_all_levels();
            }
        }
        self.push_wired(false);
        self.publish();
    }

    pub(super) fn push_wired(&mut self, again: bool) {
        let ids: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| matches!(s.link, Link::Aa(_)) && s.transport == Transport::Usb)
            .flat_map(|s| {
                let d = &s.device;
                [&d.instance_id, &d.bt_mac, &d.usb_serial]
                    .into_iter()
                    .flatten()
                    .cloned()
            })
            .collect();
        if let Some(io) = self.hands_free.wired(ids, again) {
            let _ = self.phone_io.send(io);
        }
    }

    pub(super) fn session_of(&self, ids: &Ids) -> Option<(u32, bool)> {
        if !ids.any() {
            return None;
        }
        let i = self.sessions.iter().position(|s| s.device.overlaps(ids))?;
        Some((i as u32 + 1, self.sessions[i].active))
    }

    pub(super) fn targets(&self) -> Vec<(String, Option<String>)> {
        let on_cable = |mac: &str| {
            self.sessions.iter().chain(&self.waiting).any(|s| {
                s.transport == Transport::Usb
                    && s.device
                        .bt_mac
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(mac))
            })
        };
        devices::reconnect_targets(
            &self.devices.registry,
            devices::Paging::of(&self.hub.config()),
            &|ids| self.session_of(ids).is_some(),
            &on_cable,
        )
    }

    pub(super) fn select_device(&mut self, id: &str) {
        if let Some(link) = ap::link_of(id) {
            if let Some(index) = self.by_link(link).map(|s| s.index) {
                println!("[core] picked {id}, session #{index}");
                self.activate(index);
            }
            return;
        }
        let ids = match self.devices.registry.by_id(id) {
            Some(e) => e.ids(),
            None => Ids {
                bt_mac: Some(id.to_string()),
                wifi_mac: Some(id.to_string()),
                usb_udid: Some(id.to_string()),
                instance_id: Some(id.to_string()),
                ..Default::default()
            },
        };
        match self.by_identity(&ids) {
            Some(i) => {
                println!("[core] picked {id}, session #{}", self.sessions[i].index);
                let index = self.sessions[i].index;
                self.activate(index);
            }
            None => {
                if let Some((position, _)) = self.ap_session_of(&ids) {
                    let index = self.sessions[position as usize - 1].index;
                    println!("[core] picked {id}, session #{index}");
                    self.activate(index);
                    return;
                }
                let entry = self.devices.registry.by_id(id);
                let protocol = entry.and_then(|e| e.view_protocol());
                let mac = entry
                    .and_then(|e| e.bt_mac().map(str::to_string))
                    .or_else(|| id.contains(':').then(|| id.to_string()));
                if let Some(mac) = mac {
                    tokio::spawn(self.devices.shared.clone().wake(mac, protocol));
                }
            }
        }
    }

    pub(super) fn forget_device(&mut self, id: &str) {
        if let Some(link) = ap::link_of(id) {
            self.tell(link, Do::Close);
            return;
        }
        let Some(gone) = self.devices.registry.forget(id) else {
            return;
        };
        if let Some((position, _)) = self.ap_session_of(&gone.ids()) {
            let link = self.sessions[position as usize - 1].link;
            self.tell(link, Do::Close);
        }
        if let Some(i) = self.by_identity(&gone.ids()) {
            let session = self.sessions[i].link;
            println!(
                "[core] forget {id} ends session #{}",
                self.sessions[i].index
            );
            let (cp, aa) = (self.cp.clone(), self.aa.clone());
            tokio::spawn(async move {
                tokio::time::sleep(FORGET_GRACE).await;
                match session {
                    Link::Cp(id) => cp.send(CpCmd::Close { id }),
                    Link::Aa(id) => aa.send(AaCmd::Close { id }),
                    Link::Ap(_) => {}
                }
            });
        }
        for s in &self.waiting {
            if s.device.overlaps(&gone.ids()) {
                self.tell(s.link, Do::Close);
            }
        }
        if let Some(mac) = gone.bt_mac() {
            tokio::spawn(self.devices.shared.clone().unpair(mac.to_string()));
        }
        self.publish();
    }

    pub(super) fn publish(&mut self) {
        let mut list = devices::views(&self.devices.registry, &|ids| {
            self.session_of(ids).or_else(|| self.ap_session_of(ids))
        });
        list.extend(self.ap_views());
        list.sort_by_key(|v| v.session.unwrap_or(u32::MAX));
        let targets = self.targets();
        self.devices.page(targets, false);
        let main = self.front_main();
        let (cluster, aux) = (self.wants.cluster, self.wants.aux);
        let position = self.sessions.iter().position(|s| s.active);
        let active = position.map(|i| self.sessions[i].link.protocol());
        let video = position.is_some_and(|i| self.sessions[i].video);
        let local_video = self.local_video.filter(|_| main != Front::Projection);
        let sessions = Sessions {
            active,
            video,
            held: !self.cp_signals.video_allowed()
                && (local_video.is_some() || video && active == Some(Protocol::Airplay)),
            position: position.map_or(0, |i| i as u32 + 1),
            total: self.sessions.len() as u32,
        };
        let (now_playing, video_playback, mut navigation, route) = self
            .active()
            .map(|s| {
                (
                    match s.link {
                        Link::Ap(id) => self.ap_now_playing(id, &s.now_playing),
                        _ => s.now_playing.clone(),
                    },
                    s.video_playback,
                    s.navigation.clone(),
                    s.route.clone(),
                )
            })
            .unwrap_or_default();
        let video_playback = local_video.or(video_playback);
        written_out(
            &mut navigation,
            nav_text::Language::of(&self.config_seen.language),
        );
        self.router.report(
            crate::media::Kind::Phone,
            active.map(|p| phone_now(now_playing, p)),
        );
        let (asked, video) = (self.wants.main, sessions.video);
        self.hub.update(|s| {
            if s.front.main != main {
                println!(
                    "[core] main screen {:?} -> {main:?} (asked {asked:?}, video {video})",
                    s.front.main
                );
            }
            if s.front.cluster != cluster {
                println!("[core] cluster screen {:?} -> {cluster:?}", s.front.cluster);
            }
            if s.front.aux != aux {
                println!("[core] aux screen {:?} -> {aux:?}", s.front.aux);
            }
            s.front.main = main;
            s.front.cluster = cluster;
            s.front.aux = aux;
            s.sessions = sessions;
            s.video_playback = video_playback;
            s.navigation = navigation;
            s.route = route;
            s.devices = list;
            s.cluster = self.cluster.clone();
        });
    }
}

fn phone_now(now: NowPlaying, on: Protocol) -> NowPlaying {
    let seek = matches!(on, Protocol::Carplay | Protocol::Airplay);
    NowPlaying {
        player: Some(Player::Phone),
        can: MediaCaps {
            pause: true,
            next: true,
            previous: true,
            seek,
            ..Default::default()
        },
        ..now
    }
}

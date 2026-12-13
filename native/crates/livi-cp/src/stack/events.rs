// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;

const ZOOM_IN: u64 = 0;
const ZOOM_OUT: u64 = 1;

impl<M: Media> Conn<M> {
    pub(super) fn on_event_connection(&mut self, sock: TcpStream) {
        println!("[cpStack] event channel connected");
        let Some(shared) = self.pair_verify.shared_secret() else {
            return;
        };
        let (read, write) = session_keys::events(&shared);
        let (rd, wr) = sock.into_split();
        self.event = Some(EventConn {
            read: rd,
            write: wr,
            cipher: ControlCipher::new(read, write),
            sealed: Vec::new(),
            plain: Vec::new(),
            cseq: 0,
        });
    }

    pub(super) async fn on_event_bytes(&mut self, chunk: &[u8]) {
        let debug = self.ctx.debug;
        let Some(ev) = self.event.as_mut() else {
            return;
        };
        ev.sealed.extend_from_slice(chunk);
        if ev.cipher.open(&mut ev.sealed, &mut ev.plain).is_err() {
            println!("[cpStack] event channel decrypt failed");
            return;
        }
        let Ok((messages, rest)) = rtsp::parse(&ev.plain) else {
            println!("[cpStack] event message too large, event channel dropped");
            self.event = None;
            return;
        };
        ev.plain = rest;
        for msg in messages {
            if msg.method.starts_with("RTSP/") || msg.method.starts_with("HTTP/") {
                if msg.path != "200" || (debug && !msg.body.is_empty()) {
                    let body = match bplist::decode(&msg.body) {
                        Ok(v) => format!(" {v:?}"),
                        Err(_) if msg.body.is_empty() => String::new(),
                        Err(_) => format!(" ({}B non-plist body)", msg.body.len()),
                    };
                    println!(
                        "[cpStack] event response {} {}{body}",
                        msg.path, msg.protocol
                    );
                }
                continue;
            }
            let decoded = if msg.body.is_empty() {
                String::new()
            } else {
                match bplist::decode(&msg.body) {
                    Ok(v) => format!(" {v:?}"),
                    Err(_) => format!(" ({}B non-plist body)", msg.body.len()),
                }
            };
            println!("[cpStack] event < {} {}{decoded}", msg.method, msg.path);
            let answer = rtsp::build_response(&msg, status(200));
            let sealed = ev.cipher.encrypt(&answer);
            if ev.write.write_all(&sealed).await.is_err() {
                return;
            }
        }
    }

    pub(super) async fn send_event_command(&mut self, body: &Value) {
        self.send_event_command_with(body, "").await;
    }

    pub(super) async fn send_event_command_with(&mut self, body: &Value, headers: &str) {
        let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
        if self.ctx.debug && !matches!(kind, "hidSendReport" | "iAPSendMessage") {
            println!("[cpStack] event > {}{body:?}", headers.replace("\r\n", " "));
        }
        let Some(ev) = self.event.as_mut() else {
            return;
        };
        ev.cseq += 1;
        let payload = bplist::encode(body);
        let mut msg = format!(
            "POST /command RTSP/1.0\r\nContent-Type: {PLIST}\r\nContent-Length: {}\r\nCSeq: {}\r\n{headers}\r\n",
            payload.len(),
            ev.cseq
        )
        .into_bytes();
        msg.extend_from_slice(&payload);
        let sealed = ev.cipher.encrypt(&msg);
        let _ = ev.write.write_all(&sealed).await;
    }

    pub(super) async fn send_hid(&mut self, uid: u32, report: &[u8]) {
        self.send_event_command(&dict([
            ("type", Value::String("hidSendReport".into())),
            ("uuid", Value::String(format!("{uid:x}"))),
            ("hidReport", Value::Data(report.to_vec())),
        ]))
        .await;
    }

    async fn send_night_mode(&mut self, night: bool) {
        self.send_event_command(&dict([
            ("type", Value::String("setNightMode".into())),
            ("params", dict([("nightMode", Value::Bool(night))])),
        ]))
        .await;
    }

    pub(super) async fn send_surface(&mut self, surface: Surface, night: bool) {
        if surface == Surface::MainMap {
            self.send_night_mode(night).await;
            return;
        }
        let uuid = if surface.on_cluster() {
            if self.told(|info| info.cluster.is_none()) {
                return;
            }
            self.alt_uuid()
        } else {
            self.main_uuid()
        };
        self.send_event_command(&dict([
            ("type", Value::String(surface.update().into())),
            (
                "params",
                dict([
                    ("uuid", Value::String(uuid)),
                    ("appearanceMode", Value::Int(u64::from(night))),
                    ("appearanceSetting", Value::Int(self.appearance_setting)),
                ]),
            ),
        ]))
        .await;
    }

    pub(super) async fn send_surfaces(&mut self) {
        for surface in Surface::ALL {
            if let Some(night) = self.appearance[surface as usize] {
                self.send_surface(surface, night).await;
            }
        }
    }

    pub(super) async fn follow_appearance_setting(&mut self) {
        let setting = self.ctx.config.borrow().info.appearance_setting;
        if setting != self.appearance_setting {
            self.appearance_setting = setting;
            self.send_surfaces().await;
        }
    }

    pub(super) async fn send_limited_ui(&mut self, limited: bool) {
        self.send_event_command(&dict([
            ("type", Value::String("setLimitedUI".into())),
            ("params", dict([("limitedUI", Value::Bool(limited))])),
        ]))
        .await;
    }

    pub(super) async fn send_view_area(&mut self, index: u64) {
        if self.event.is_none() || self.told(|info| info.main.alt_view_area.is_none()) {
            return;
        }
        self.send_event_command(&dict([
            ("type", Value::String("updateViewArea".into())),
            (
                "params",
                dict([
                    ("uuid", Value::String(self.main_uuid())),
                    ("viewAreaIndex", Value::Int(index.min(1))),
                    ("adjacentViewAreas", Value::Array(Vec::new())),
                    ("animationDurationMillis", Value::Int(200)),
                ]),
            ),
        ]))
        .await;
    }

    pub(super) async fn force_keyframe(&mut self, uuid: &str) {
        self.send_event_command(&dict([
            ("type", Value::String("forceKeyFrame".into())),
            ("params", dict([("uuid", Value::String(uuid.into()))])),
        ]))
        .await;
    }

    pub(super) async fn change_map_zoom(&mut self, zoom_in: bool) {
        let direction = if zoom_in { "in" } else { "out" };
        if !self.cluster_want || self.told(|info| info.cluster.is_none()) {
            println!("[cpStack] changeMapZoomLevel {direction} skipped, no cluster stream shown");
            return;
        }
        let uuid = self.alt_uuid();
        println!("[cpStack] changeMapZoomLevel {direction} on {uuid}");
        self.send_event_command(&dict([
            ("type", Value::String("changeMapZoomLevel".into())),
            (
                "params",
                dict([
                    (
                        "zoomDirection",
                        Value::Int(if zoom_in { ZOOM_IN } else { ZOOM_OUT }),
                    ),
                    ("uuid", Value::String(uuid)),
                ]),
            ),
        ]))
        .await;
    }

    pub(super) async fn activate_cluster_stream(&mut self) {
        let url = self.wanted_cluster_url();
        self.send_event_command(&dict([
            ("type", Value::String("showUI".into())),
            (
                "params",
                dict([
                    ("uuid", Value::String(self.alt_uuid())),
                    ("url", Value::String(url.clone())),
                ]),
            ),
        ]))
        .await;
        self.cluster_url = Some(url);
        self.force_keyframe(&self.alt_uuid()).await;
    }

    pub(super) fn told<T>(&self, read: impl FnOnce(&InfoConfig) -> T) -> T {
        match &self.told_info {
            Some(info) => read(info),
            None => read(&self.ctx.config.borrow().info),
        }
    }

    pub(super) fn main_uuid(&self) -> String {
        self.told(|info| info::display_uuids(info).0)
    }

    pub(super) fn alt_uuid(&self) -> String {
        self.told(|info| info::display_uuids(info).1)
    }

    pub(super) fn wanted_cluster_url(&self) -> String {
        let url = &self.ctx.config.borrow().cluster_url;
        if url.is_empty() {
            CLUSTER_MAP_URL.into()
        } else {
            url.clone()
        }
    }

    pub(super) async fn follow_cluster_url(&mut self) {
        if self.cluster_url.is_none()
            || self.cluster_url == Some(self.wanted_cluster_url())
            || !self.cluster_want
            || self.event.is_none()
            || !self.main_stream_ready
        {
            return;
        }
        self.activate_cluster_stream().await;
    }
}

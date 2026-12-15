// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub mod auth;
pub mod board;
mod filter;
pub mod tls;

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Query, Request, State as Shared};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, UPGRADE, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use jiff::Timestamp;
use livi_core_proto::state::State;
use livi_core_proto::vss::{self, Datatype, Kind, Signal};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tower_http::cors::CorsLayer;

use self::auth::{Grant, Keys, Right};
use self::board::{Board, Point};
use self::filter::Trigger;

pub const PORT: u16 = 6443;
pub const FEED: &str = "/_livi/feed";
const IMAGE: &str = "/_livi/image/";
const SUBPROTOCOL: &str = "VISSv3";
const MISSING: &str = "viss-inline:Data-not-available";
const BODY_LIMIT: usize = 1 << 20;
const SERVER: [&str; 5] = [
    "Server.Support.Profile",
    "Server.Support.Protocol",
    "Server.Support.Filter",
    "Server.Config.Protocol.Http.Primary.PortNum",
    "Server.Config.Protocol.Websocket.Primary.PortNum",
];

pub fn write_private(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("{}: {e}", file.display()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub number: u16,
    reason: &'static str,
    pub description: String,
}

impl Fail {
    fn new(number: u16, reason: &'static str, description: &str) -> Self {
        Self {
            number,
            reason,
            description: description.into(),
        }
    }

    fn bad_request(description: &str) -> Self {
        Self::new(400, "bad_request", description)
    }

    fn invalid_data(description: &str) -> Self {
        Self::new(400, "invalid_data", description)
    }

    fn unavailable(description: &str) -> Self {
        Self::new(404, "unavailable_data", description)
    }

    fn json(&self) -> Value {
        json!({
            "number": self.number.to_string(),
            "reason": self.reason,
            "description": self.description,
        })
    }
}

fn ts(t: Timestamp) -> String {
    t.to_string()
}

pub fn to_viss(value: &Value) -> Value {
    match value {
        Value::Bool(b) => b.to_string().into(),
        Value::Number(n) => n.to_string().into(),
        Value::Array(items) => Value::Array(items.iter().map(to_viss).collect()),
        _ => value.clone(),
    }
}

pub fn from_viss(signal: &Signal, value: &Value) -> Result<Value, String> {
    let one = |v: &Value| -> Result<Value, String> {
        let text = v.as_str().ok_or("Incorrect data type")?;
        match signal.datatype {
            Datatype::Boolean => match text {
                "true" => Ok(true.into()),
                "false" => Ok(false.into()),
                _ => Err("Incorrect data type".into()),
            },
            Datatype::String => Ok(text.into()),
            _ => serde_json::from_str::<serde_json::Number>(text)
                .map(Value::Number)
                .map_err(|_| "Incorrect data type".into()),
        }
    };
    if signal.array {
        value
            .as_array()
            .ok_or("Incorrect data type")?
            .iter()
            .map(one)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array)
    } else {
        one(value)
    }
}

pub fn image_path(image: &str) -> String {
    let mut hasher = DefaultHasher::new();
    image.hash(&mut hasher);
    format!("{IMAGE}{:016x}", hasher.finish())
}

fn image_type(image: &[u8]) -> &'static str {
    match image {
        [0xff, 0xd8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        _ => "application/octet-stream",
    }
}

fn server_value(path: &str) -> Option<Value> {
    Some(match path {
        "Server.Support.Profile" => json!(["VehicleData"]),
        "Server.Support.Protocol" => json!(["Http", "Websocket"]),
        "Server.Support.Filter" => json!(filter::SUPPORTED),
        "Server.Config.Protocol.Http.Primary.PortNum"
        | "Server.Config.Protocol.Websocket.Primary.PortNum" => json!(PORT),
        _ => return None,
    })
}

fn leaves() -> impl Iterator<Item = &'static str> {
    vss::SIGNALS.iter().map(|s| s.path).chain(SERVER)
}

fn segment(s: &str, wildcard: bool) -> bool {
    (wildcard && s == "*")
        || (s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

fn normal(path: &str, wildcard: bool) -> Result<String, Fail> {
    let path = path.replace('/', ".");
    if path.split('.').all(|s| segment(s, wildcard)) {
        Ok(path)
    } else {
        Err(Fail::bad_request("Missing or invalid path"))
    }
}

fn matches(pattern: &[&str], leaf: &str) -> bool {
    let segments: Vec<&str> = leaf.split('.').collect();
    segments.len() >= pattern.len()
        && pattern
            .iter()
            .zip(&segments)
            .all(|(p, s)| *p == "*" || p == s)
}

fn resolve(base: &str, relative: Option<&[String]>) -> Result<Vec<String>, Fail> {
    let base = normal(base, false)?;
    let patterns = match relative {
        None => vec![base],
        Some(rel) => rel
            .iter()
            .map(|r| normal(r, true).map(|r| format!("{base}.{r}")))
            .collect::<Result<_, _>>()?,
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for pattern in patterns {
        let segments: Vec<&str> = pattern.split('.').collect();
        let mut found = false;
        for leaf in leaves().filter(|l| matches(&segments, l)) {
            found = true;
            if seen.insert(leaf) {
                out.push(leaf.to_string());
            }
        }
        if !found {
            return Err(Fail::unavailable("Data is unknown"));
        }
    }
    Ok(out)
}

pub struct Inputs {
    pub wishes: mpsc::UnboundedReceiver<Value>,
    pub feeds: mpsc::UnboundedReceiver<Value>,
}

#[derive(Clone)]
pub struct Viss {
    board: Board,
    keys: Arc<Keys>,
    state: watch::Receiver<State>,
    wishes: mpsc::UnboundedSender<Value>,
    feeds: mpsc::UnboundedSender<Value>,
    started: Timestamp,
    issued_only: bool,
}

impl Viss {
    pub fn new(board: Board, keys: Keys, state: watch::Receiver<State>) -> (Self, Inputs) {
        let (wishes, wished) = mpsc::unbounded_channel();
        let (feeds, fed) = mpsc::unbounded_channel();
        let viss = Self {
            board,
            keys: Arc::new(keys),
            state,
            wishes,
            feeds,
            started: Timestamp::now(),
            issued_only: cfg!(in_process),
        };
        (
            viss,
            Inputs {
                wishes: wished,
                feeds: fed,
            },
        )
    }

    fn point(&self, path: &str) -> Option<Point> {
        server_value(path)
            .map(|value| Point {
                value,
                ts: self.started,
            })
            .or_else(|| self.board.get(path))
    }

    fn data(&self, leaves: &[String], many: bool) -> Result<Value, Fail> {
        let now = Timestamp::now();
        let mut any = false;
        let items: Vec<Value> = leaves
            .iter()
            .map(|leaf| {
                let dp = match self.point(leaf) {
                    Some(p) => {
                        any = true;
                        json!({ "value": to_viss(&p.value), "ts": ts(p.ts) })
                    }
                    None => json!({ "value": MISSING, "ts": ts(now) }),
                };
                json!({ "path": leaf, "dp": dp })
            })
            .collect();
        if !any {
            return Err(Fail::unavailable("Data temporarily unaccessible"));
        }
        Ok(match items.as_slice() {
            [one] if !many => one.clone(),
            _ => Value::Array(items),
        })
    }

    fn grant(&self, token: Option<&str>) -> Result<Option<Grant>, Fail> {
        token
            .map(|t| {
                let unknown =
                    self.issued_only && self.state.borrow().api_token.as_deref() != Some(t);
                let grant = if unknown {
                    Err("it is not the one from the settings".to_string())
                } else {
                    self.keys.check(t)
                };
                grant.map_err(|e| {
                    Fail::new(
                        401,
                        "invalid_token",
                        &format!("Access token is invalid: {e}"),
                    )
                })
            })
            .transpose()
    }

    fn need(&self, token: Option<&str>, right: Right, paths: &[&str]) -> Result<(), Fail> {
        let grant = self
            .grant(token)?
            .ok_or_else(|| Fail::new(401, "invalid_token", "Access token is missing"))?;
        match paths.iter().find(|p| !grant.allows(right, p)) {
            Some(p) => Err(Fail::new(
                403,
                "forbidden_request",
                &format!("the token does not allow {p}"),
            )),
            None => Ok(()),
        }
    }

    pub fn get(
        &self,
        token: Option<&str>,
        path: &str,
        filter: Option<&Value>,
    ) -> Result<Value, Fail> {
        self.grant(token)?;
        let f = filter::parse(filter)?;
        if f.trigger.is_some() {
            return Err(Fail::bad_request("Incorrect filter"));
        }
        let leaves = resolve(path, f.paths.as_deref())?;
        self.data(&leaves, f.paths.is_some())
    }

    fn image(&self, token: Option<&str>, path: &str) -> Result<Vec<u8>, Fail> {
        self.grant(token)?;
        let image = {
            let s = self.state.borrow();
            [
                s.now_playing.artwork.as_deref(),
                s.navigation.image.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find(|i| image_path(i) == path)
            .map(str::to_string)
        };
        image
            .and_then(|i| STANDARD.decode(i).ok())
            .ok_or_else(|| Fail::unavailable("Data is unknown"))
    }

    pub fn get_many(&self, token: Option<&str>, paths: &[Value]) -> Result<Value, Fail> {
        self.grant(token)?;
        let leaves = paths
            .iter()
            .map(|p| {
                let path = p
                    .as_str()
                    .ok_or_else(|| Fail::bad_request("Missing or invalid path"))
                    .and_then(|p| normal(p, false))?;
                if leaves().any(|l| l == path) {
                    Ok(path)
                } else {
                    Err(Fail::unavailable("Data is unknown"))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.data(&leaves, true)
    }

    pub fn set(&self, token: Option<&str>, items: &[(String, Value)]) -> Result<(), Fail> {
        let paths = items
            .iter()
            .map(|(p, _)| normal(p, false))
            .collect::<Result<Vec<_>, _>>()?;
        let named: Vec<&str> = paths.iter().map(String::as_str).collect();
        self.need(token, Right::Actuate, &named)?;
        let mut patch = Map::new();
        for (path, (_, value)) in paths.iter().zip(items) {
            let Some(signal) = vss::signal(path) else {
                let branch = format!("{path}.");
                return Err(if leaves().any(|l| l.starts_with(&branch)) {
                    Fail::invalid_data("Requested action on a branch is not supported")
                } else {
                    Fail::unavailable("Data is unknown")
                });
            };
            if signal.kind != Kind::Actuator {
                return Err(Fail::invalid_data("Update of a sensor is not supported"));
            }
            let typed = from_viss(signal, value).map_err(|e| Fail::invalid_data(&e))?;
            signal
                .check(&typed)
                .map_err(|e| Fail::invalid_data(&format!("Data value outside limit, {e}")))?;
            patch.insert(path.clone(), typed);
        }
        let (patch, refused) = super::api::screened(Value::Object(patch), &self.state);
        if let Some(r) = refused.first() {
            return Err(Fail::invalid_data(&r.to_string()));
        }
        let _ = self.wishes.send(patch);
        Ok(())
    }

    pub fn feed(&self, token: Option<&str>, body: &[u8]) -> Result<(), Fail> {
        let patch: Value = serde_json::from_slice(body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| Fail::bad_request("a feed is a JSON object of VSS paths"))?;
        let named: Vec<&str> = patch
            .as_object()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        self.need(token, Right::Provide, &named)?;
        let (patch, refused) = super::api::screened(patch, &self.state);
        if patch.as_object().is_some_and(|m| !m.is_empty()) {
            let _ = self.feeds.send(patch);
        }
        if refused.is_empty() {
            Ok(())
        } else {
            let lines: Vec<String> = refused.iter().map(ToString::to_string).collect();
            Err(Fail::invalid_data(&lines.join("\n")))
        }
    }
}

fn items(req: &Map<String, Value>) -> Result<Vec<(String, Value)>, Fail> {
    let bad = || Fail::bad_request("Missing or invalid value");
    match (req.get("path"), req.get("value"), req.get("data")) {
        (Some(Value::String(p)), Some(v), _) => Ok(vec![(p.clone(), v.clone())]),
        (None, _, Some(Value::Array(data))) if !data.is_empty() => data
            .iter()
            .map(
                |d| match (d.get("path").and_then(Value::as_str), d.get("value")) {
                    (Some(p), Some(v)) => Ok((p.to_string(), v.clone())),
                    _ => Err(bad()),
                },
            )
            .collect(),
        _ => Err(bad()),
    }
}

fn one(key: &str, value: Value) -> Map<String, Value> {
    Map::from_iter([(key.to_string(), value)])
}

struct Session {
    viss: Viss,
    subs: HashMap<String, JoinHandle<()>>,
    next: u64,
    out: mpsc::Sender<Value>,
}

impl Session {
    fn handle(&mut self, text: &str) -> Value {
        let now = ts(Timestamp::now());
        let req = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(req)) => req,
            _ => {
                let fail = Fail::bad_request("Missing or invalid action");
                return json!({ "error": fail.json(), "ts": now });
            }
        };
        let action = req.get("action").and_then(Value::as_str);
        let id = req.get("requestId").and_then(Value::as_str);
        let token = req.get("authorization").and_then(Value::as_str);
        let result = match (action, id) {
            (_, None) => Err(Fail::bad_request("Missing or invalid requestId")),
            (Some("get"), _) => match (req.get("path"), req.get("data")) {
                (Some(Value::String(p)), _) => self.viss.get(token, p, req.get("filter")),
                (None, Some(Value::Array(paths))) => self.viss.get_many(token, paths),
                _ => Err(Fail::bad_request("Missing or invalid path")),
            }
            .map(|data| one("data", data)),
            (Some("set"), _) => items(&req)
                .and_then(|items| self.viss.set(token, &items))
                .map(|()| Map::new()),
            (Some("subscribe"), _) => self.subscribe(token, &req),
            (Some("unsubscribe"), _) => self.unsubscribe(&req),
            _ => Err(Fail::bad_request("Missing or invalid action")),
        };
        let mut reply = Map::new();
        if let Some(action) = action {
            reply.insert("action".into(), action.into());
        }
        if let Some(id) = id {
            reply.insert("requestId".into(), id.into());
        }
        match result {
            Ok(body) => reply.extend(body),
            Err(fail) => {
                reply.insert("error".into(), fail.json());
            }
        }
        reply.insert("ts".into(), now.into());
        Value::Object(reply)
    }

    fn subscribe(
        &mut self,
        token: Option<&str>,
        req: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Fail> {
        self.viss.grant(token)?;
        let path = req
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| Fail::bad_request("Missing or invalid path"))?;
        let f = filter::parse(req.get("filter"))?;
        let trigger = f
            .trigger
            .ok_or_else(|| Fail::bad_request("Missing or invalid filter"))?;
        let leaves = resolve(path, f.paths.as_deref())?;
        let watched = if f.paths.is_some() {
            leaves[..1].to_vec()
        } else {
            leaves.clone()
        };
        self.next += 1;
        let id = self.next.to_string();
        let task = tokio::spawn(follow(
            self.viss.clone(),
            id.clone(),
            leaves,
            watched,
            trigger,
            self.out.clone(),
        ));
        self.subs.insert(id.clone(), task);
        Ok(one("subscriptionId", id.into()))
    }

    fn unsubscribe(&mut self, req: &Map<String, Value>) -> Result<Map<String, Value>, Fail> {
        let id = req
            .get("subscriptionId")
            .and_then(Value::as_str)
            .ok_or_else(|| Fail::bad_request("Missing or invalid subscriptionId"))?;
        self.subs
            .remove(id)
            .ok_or_else(|| Fail::unavailable("Unknown subscription Id"))?
            .abort();
        Ok(one("subscriptionId", id.into()))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in self.subs.values() {
            task.abort();
        }
    }
}

async fn follow(
    viss: Viss,
    id: String,
    leaves: Vec<String>,
    watched: Vec<String>,
    trigger: Trigger,
    out: mpsc::Sender<Value>,
) {
    let event = |viss: &Viss| {
        viss.data(&leaves, leaves.len() > 1).ok().map(|data| {
            json!({
                "action": "subscription",
                "subscriptionId": id,
                "data": data,
                "ts": ts(Timestamp::now()),
            })
        })
    };
    match trigger {
        Trigger::Every(period) => {
            let mut tick = tokio::time::interval(period);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Some(e) = event(&viss)
                    && out.send(e).await.is_err()
                {
                    return;
                }
            }
        }
        Trigger::Change { op, diff } => {
            let mut changes = viss.board.changes();
            let mut last: HashMap<String, Option<Value>> = watched
                .iter()
                .map(|w| (w.clone(), viss.point(w).map(|p| p.value)))
                .collect();
            loop {
                let changed: Vec<String> = match changes.recv().await {
                    Ok(paths) => paths
                        .iter()
                        .filter(|p| last.contains_key(*p))
                        .cloned()
                        .collect(),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => watched.clone(),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let mut fire = false;
                for path in changed {
                    let now = viss.point(&path).map(|p| p.value);
                    let before = last.get(&path).cloned().flatten();
                    if filter::fires(op, diff, before.as_ref(), now.as_ref()) {
                        last.insert(path, now);
                        fire = true;
                    }
                }
                if fire
                    && let Some(e) = event(&viss)
                    && out.send(e).await.is_err()
                {
                    return;
                }
            }
        }
    }
}

async fn session(viss: Viss, mut socket: WebSocket) {
    let (out, mut events) = mpsc::channel(64);
    let mut s = Session {
        viss,
        subs: HashMap::new(),
        next: 0,
        out,
    };
    loop {
        let reply = tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => s.handle(text.as_str()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
            Some(event) = events.recv() => event,
        };
        if socket
            .send(Message::Text(reply.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
}

fn answer(result: Result<Map<String, Value>, Fail>) -> Response {
    let now = ts(Timestamp::now());
    match result {
        Ok(mut body) => {
            body.insert("ts".into(), now.into());
            (StatusCode::OK, axum::Json(Value::Object(body))).into_response()
        }
        Err(fail) => {
            let status = StatusCode::from_u16(fail.number).unwrap_or(StatusCode::BAD_REQUEST);
            let mut r = (
                status,
                axum::Json(json!({ "error": fail.json(), "ts": now })),
            )
                .into_response();
            if fail.number == 401 {
                r.headers_mut().insert(
                    WWW_AUTHENTICATE,
                    HeaderValue::from_static("Bearer realm=\"LIVI\", error=\"invalid_token\""),
                );
            }
            r
        }
    }
}

async fn handle(Shared(viss): Shared<Viss>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    if parts.headers.contains_key(UPGRADE) {
        return match WebSocketUpgrade::from_request_parts(&mut parts, &viss).await {
            Ok(ws) => {
                let ws = ws.protocols([SUBPROTOCOL]);
                if ws.selected_protocol().is_none() {
                    return answer(Err(Fail::bad_request(
                        "the WebSocket subprotocol is VISSv3",
                    )));
                }
                ws.on_upgrade(move |socket| session(viss, socket))
            }
            Err(rejection) => rejection.into_response(),
        };
    }
    let token = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let Ok(body) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return answer(Err(Fail::bad_request("the request body is too large")));
    };
    let json = || {
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| Fail::bad_request("Missing or invalid value"))
    };
    let path = parts.uri.path();
    if parts.method == Method::GET && path.starts_with(IMAGE) {
        return match viss.image(token, path) {
            Ok(image) => ([(CONTENT_TYPE, image_type(&image))], image).into_response(),
            Err(fail) => answer(Err(fail)),
        };
    }
    let result = match (&parts.method, path) {
        (&Method::POST, FEED) => viss.feed(token, &body).map(|()| Map::new()),
        (&Method::GET, "/") => Err(Fail::bad_request("Missing or invalid path")),
        (&Method::GET, p) => {
            let query = Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
                .map(|q| q.0)
                .unwrap_or_default();
            let filter = query.get("filter").map(|f| Value::String(f.clone()));
            viss.get(token, &p[1..], filter.as_ref())
                .map(|data| one("data", data))
        }
        (&Method::POST, "/") => json().and_then(|req| match req.get("data") {
            Some(Value::Array(data)) if data.iter().all(Value::is_string) && !data.is_empty() => {
                viss.get_many(token, data).map(|data| one("data", data))
            }
            _ => items(&req)
                .and_then(|items| viss.set(token, &items))
                .map(|()| Map::new()),
        }),
        (&Method::POST, p) => json().and_then(|mut req| {
            let value = req
                .remove("value")
                .ok_or_else(|| Fail::bad_request("Missing or invalid value"))?;
            viss.set(token, &[(p[1..].to_string(), value)])
                .map(|()| Map::new())
        }),
        _ => Err(Fail::bad_request("Missing or invalid action")),
    };
    answer(result)
}

pub fn router(viss: Viss) -> axum::Router {
    axum::Router::new()
        .fallback(handle)
        .with_state(viss)
        .layer(CorsLayer::permissive())
}

pub async fn serve(app: axum::Router, tls: Arc<rustls::ServerConfig>) {
    for addr in [format!("[::]:{PORT}"), format!("0.0.0.0:{PORT}")] {
        let listener = match std::net::TcpListener::bind(&addr) {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("[api] cannot listen on {addr}: {e}");
                continue;
            }
        };
        let _ = listener.set_nonblocking(true);
        let config = axum_server::tls_rustls::RustlsConfig::from_config(tls.clone());
        let server = match axum_server::tls_rustls::from_tcp_rustls(listener, config) {
            Ok(server) => server,
            Err(e) => {
                eprintln!("[api] cannot serve on {addr}: {e}");
                return;
            }
        };
        println!("[api] VISS on port {PORT}");
        if let Err(e) = server.serve(app.into_make_service()).await {
            eprintln!("[api] server stopped: {e}");
        }
        return;
    }
}

#[cfg(test)]
mod tests;

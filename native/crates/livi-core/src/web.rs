// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::env::consts::ARCH;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Query, Request, State as Shared};
use axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, HOST, ORIGIN};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use livi_base::hex::encode as hex;
use livi_core_proto::message::Action;
use livi_core_proto::state::{Interaction, State, UpdatePhase};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::{Mutex, OnceCell};

use crate::resources::platform_dir;
use crate::server::Core;
use crate::update::{PACKAGE, UpdateAsk};

mod readings;

const HEAD: usize = 20;
const LARGEST: u64 = 1 << 30;
const ANSWER: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_secs(30);
const BUSY: &str = "another update is in progress";

type Fail = (StatusCode, Json<Value>);

fn fail(status: StatusCode, error: impl ToString) -> Fail {
    (
        status,
        Json(json!({ "ok": false, "error": error.to_string() })),
    )
}

fn broken(e: impl ToString) -> Fail {
    fail(StatusCode::INTERNAL_SERVER_ERROR, e)
}

fn done(message: &str) -> Json<Value> {
    Json(json!({ "ok": true, "message": message }))
}

struct Web {
    core: Arc<Core>,
    image: PathBuf,
    upload: PathBuf,
    sum: OnceCell<String>,
    uploading: Mutex<()>,
    declined: Mutex<Option<Instant>>,
}

impl Web {
    async fn read_sum(self: Arc<Self>) {
        let image = self.image.clone();
        let read = self
            .sum
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(move || sum_of(&image))
                    .await
                    .map_err(std::io::Error::other)?
            })
            .await;
        if let Err(e) = read {
            eprintln!("[web] {}: {e}", self.image.display());
        }
    }

    fn idle(&self) -> bool {
        matches!(
            self.core.hub.watch().borrow().update.phase,
            UpdatePhase::Idle | UpdatePhase::Error
        )
    }

    async fn confirm_restart(&self, wait: Duration) -> Result<Json<Value>, Fail> {
        let later = |why| fail(StatusCode::CONFLICT, why);
        let mut declined = self
            .declined
            .try_lock()
            .map_err(|_| later("already waiting for the LIVI display"))?;
        if declined.is_some_and(|at| at.elapsed() < PAUSE) {
            return Err(later("not confirmed, please wait before asking again"));
        }
        let mut shown = false;
        self.core.hub.update(|s| {
            if s.interaction.is_none() {
                shown = true;
                s.interaction = Some(Interaction::Restart {
                    host: crate::system::power::owns_host(),
                    seconds: wait.as_secs() as u32,
                });
            }
        });
        if !shown {
            return Err(later("the LIVI display shows another request"));
        }
        let mut seen = self.core.hub.watch();
        let answer = seen.wait_for(|s| !matches!(s.interaction, Some(Interaction::Restart { .. })));
        let answered = tokio::time::timeout(wait, answer).await.is_ok();
        if !answered {
            let expired = Action::AnswerRestart { accept: false };
            self.core.act(expired).await.map_err(broken)?;
        }
        if self.core.restart.load(Ordering::SeqCst) {
            return Ok(done("confirmed, restarting"));
        }
        *declined = Some(Instant::now());
        let why = if answered {
            "declined on the LIVI display"
        } else {
            "not confirmed in time, nothing was restarted"
        };
        Err(fail(StatusCode::FORBIDDEN, why))
    }

    async fn reading(
        &self,
        read: impl FnOnce(&State) -> Value + Send + 'static,
    ) -> Result<Json<Value>, Fail> {
        let state = self.core.hub.watch().borrow().clone();
        tokio::task::spawn_blocking(move || Json(read(&state)))
            .await
            .map_err(broken)
    }
}

struct Partial {
    path: PathBuf,
    done: bool,
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(target_os = "linux")]
fn upload_path(image: &Path) -> PathBuf {
    let mut path = image.as_os_str().to_owned();
    path.push(".upload");
    path.into()
}

#[cfg(target_os = "android")]
fn fits(head: &[u8], _arch: &str) -> bool {
    head.len() >= HEAD && head.starts_with(b"PK\x03\x04")
}

#[cfg(target_os = "linux")]
fn fits(head: &[u8], arch: &str) -> bool {
    let machine = match arch {
        "x86_64" => 0x3e,
        "aarch64" => 0xb7,
        _ => return false,
    };
    head.len() >= HEAD
        && head.starts_with(b"\x7fELF")
        && head[8..11] == *b"AI\x02"
        && u16::from_le_bytes([head[18], head[19]]) == machine
}

fn sum_of(file: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(file)?;
    let mut sum = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buf = vec![0; 1 << 20];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(hex(sum.finish().as_ref())),
            n => sum.update(&buf[..n]),
        }
    }
}

async fn page() -> impl IntoResponse {
    (
        [(CACHE_CONTROL, "no-cache")],
        Html(livi_web::page_for("LIVI", "livi.local")),
    )
}

async fn status(Shared(web): Shared<Arc<Web>>) -> Result<Json<Value>, Fail> {
    let sum = web.sum.get().cloned();
    if sum.is_none() {
        tokio::spawn(web.clone().read_sum());
    }
    web.reading(move |s| readings::status(&s.mfi, sum.as_ref()))
        .await
}

async fn wifi(Shared(web): Shared<Arc<Web>>) -> Result<Json<Value>, Fail> {
    web.reading(|s| readings::wifi(&s.config)).await
}

async fn bluetooth(Shared(web): Shared<Arc<Web>>) -> Result<Json<Value>, Fail> {
    web.reading(|s| readings::bluetooth(&s.config)).await
}

async fn caps() -> Json<Value> {
    let image = platform_dir().map(|p| format!("-{p}{PACKAGE}"));
    Json(json!({
        "flash": { "mtd": false, "image": image },
        "led": false,
        "restart": !crate::system::power::owns_host(),
    }))
}

async fn channel(Shared(web): Shared<Arc<Web>>) -> Json<Value> {
    Json(json!({ "nightly": web.core.hub.config().update_nightly }))
}

async fn set_channel(Shared(web): Shared<Arc<Web>>, body: Bytes) -> Result<Json<Value>, Fail> {
    let wanted: Value = serde_json::from_slice(&body).unwrap_or_default();
    let nightly = match wanted["nightly"].as_u64() {
        Some(n @ 0..=1) => n == 1,
        _ => return Err(fail(StatusCode::BAD_REQUEST, "nightly must be 0 or 1")),
    };
    web.core
        .set_config(&json!({ "updateNightly": nightly }))
        .await
        .map_err(broken)?;
    Ok(done("update channel saved"))
}

async fn prepare(Shared(web): Shared<Arc<Web>>) -> Result<Json<Value>, Fail> {
    if web.idle() && web.uploading.try_lock().is_ok() {
        Ok(done("ready for the upload"))
    } else {
        Err(fail(StatusCode::CONFLICT, BUSY))
    }
}

async fn restart(Shared(web): Shared<Arc<Web>>) -> Result<Json<Value>, Fail> {
    if !web.idle() || web.uploading.try_lock().is_err() {
        return Err(fail(StatusCode::CONFLICT, BUSY));
    }
    tokio::spawn(async move { web.confirm_restart(ANSWER).await })
        .await
        .map_err(broken)?
}

#[derive(Deserialize)]
struct Expected {
    sha256: Option<String>,
}

async fn upload(
    Shared(web): Shared<Arc<Web>>,
    Query(expected): Query<Expected>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, Fail> {
    let size = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .ok_or_else(|| fail(StatusCode::LENGTH_REQUIRED, "the size is missing"))?;
    if size > LARGEST {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "the file is too large"));
    }
    let busy = || fail(StatusCode::CONFLICT, BUSY);
    let _one_at_a_time = web.uploading.try_lock().map_err(|_| busy())?;
    if !web.idle() {
        return Err(busy());
    }

    let mut partial = Partial {
        path: web.upload.clone(),
        done: false,
    };
    let mut out = tokio::fs::File::create(&partial.path)
        .await
        .map_err(|e| broken(format!("{}: {e}", partial.path.display())))?;
    let mut head = Vec::with_capacity(HEAD);
    let mut sum = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut received = 0;
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
        received += chunk.len() as u64;
        head.extend(chunk.iter().take(HEAD - head.len()));
        if head.len() == HEAD && !fits(&head, ARCH) {
            continue;
        }
        sum.update(&chunk);
        out.write_all(&chunk).await.map_err(broken)?;
    }
    if received != size {
        return Err(fail(StatusCode::BAD_REQUEST, "the upload is incomplete"));
    }
    if !fits(&head, ARCH) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("this is no LIVI for {}", platform_dir().unwrap_or(ARCH)),
        ));
    }
    if expected
        .sha256
        .is_some_and(|wanted| !wanted.eq_ignore_ascii_case(&hex(sum.finish().as_ref())))
    {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "the file is damaged, please download it again",
        ));
    }
    out.sync_all().await.map_err(broken)?;
    if !web.idle() {
        return Err(busy());
    }
    web.core
        .ask_update(UpdateAsk::Uploaded(partial.path.clone()))
        .map_err(broken)?;
    partial.done = true;
    println!("[web] {received} bytes uploaded, waiting for the confirmation");
    Ok(done(
        "uploaded, confirm the installation on the LIVI display",
    ))
}

fn foreign(req: &Request) -> bool {
    let header = |name| req.headers().get(name).and_then(|v| v.to_str().ok());
    req.method() == Method::POST
        && header(ORIGIN).is_some_and(|o| o.split_once("://").map(|(_, host)| host) != header(HOST))
}

async fn own_page_only(req: Request, next: Next) -> Response {
    if foreign(&req) {
        return fail(StatusCode::FORBIDDEN, "not from this page").into_response();
    }
    next.run(req).await
}

fn router(core: Arc<Core>, image: PathBuf, upload_to: PathBuf) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/index.html", get(page))
        .route("/api/status", get(status))
        .route("/api/wifi", get(wifi))
        .route("/api/bt", get(bluetooth))
        .route("/api/caps", get(caps))
        .route("/api/update", get(channel).post(set_channel))
        .route("/api/flash", post(upload))
        .route("/api/flash/prepare", post(prepare))
        .route(
            "/api/flash/resume",
            post(|| async { done("nothing to give back") }),
        )
        .route(
            "/api/flash/room",
            get(|| async { Json(json!({ "room": true })) }),
        )
        .route(
            "/api/flash/status",
            get(|| async { Json(json!({ "phase": "idle" })) }),
        )
        .route("/api/reboot", post(restart))
        .layer(middleware::from_fn(own_page_only))
        .with_state(Arc::new(Web {
            core,
            image,
            upload: upload_to,
            sum: OnceCell::new(),
            uploading: Mutex::new(()),
            declined: Mutex::new(None),
        }))
}

#[cfg(target_os = "android")]
pub struct WebHost {
    pub package: PathBuf,
    pub upload: PathBuf,
    pub model: fn() -> String,
    pub ap: fn() -> Option<readings::Ap>,
    pub bluetooth_on: fn() -> bool,
}

#[cfg(target_os = "android")]
static DEVICE: std::sync::OnceLock<WebHost> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_web_host(host: WebHost) {
    let _ = DEVICE.set(host);
}

#[cfg(target_os = "android")]
fn places() -> Option<(PathBuf, PathBuf)> {
    DEVICE.get().map(|h| (h.package.clone(), h.upload.clone()))
}

#[cfg(target_os = "linux")]
fn places() -> Option<(PathBuf, PathBuf)> {
    let image = std::env::var_os("APPIMAGE").map(PathBuf::from)?;
    let upload = upload_path(&image);
    Some((image, upload))
}

pub async fn run(core: Arc<Core>, socket: PathBuf) {
    let Some((image, upload)) = places() else {
        return;
    };
    let _ = std::fs::remove_file(&upload);
    let _ = std::fs::remove_file(&socket);
    let listener = match UnixListener::bind(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("[web] cannot listen on {}: {e}", socket.display());
            return;
        }
    };
    if let Err(e) = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)) {
        eprintln!("[web] {}: {e}", socket.display());
        return;
    }
    if let Err(e) = axum::serve(listener, router(core, image, upload)).await {
        eprintln!("[web] server stopped: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(machine: u8) -> Vec<u8> {
        let mut head = vec![0; HEAD];
        head[..4].copy_from_slice(b"\x7fELF");
        head[8..11].copy_from_slice(b"AI\x02");
        head[18] = machine;
        head
    }

    #[test]
    fn only_an_appimage_for_this_machine_fits() {
        assert!(fits(&head(0x3e), "x86_64"));
        assert!(fits(&head(0xb7), "aarch64"));
        assert!(!fits(&head(0x3e), "aarch64"));
        assert!(!fits(&head(0x3e)[..HEAD - 1], "x86_64"));
        let mut plain = head(0x3e);
        plain[8] = 0;
        assert!(!fits(&plain, "x86_64"));
    }

    async fn ask(socket: &Path, head: &str, body: &[u8]) -> String {
        use tokio::io::AsyncReadExt;
        let mut page = tokio::net::UnixStream::connect(socket).await.unwrap();
        let head = format!(
            "{head}\r\nHost: livi.local\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        page.write_all(head.as_bytes()).await.unwrap();
        page.write_all(body).await.unwrap();
        let mut answer = String::new();
        page.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn an_uploaded_image_waits_for_the_confirmation() {
        const OWN: &str = "Origin: http://livi.local";
        let dir = crate::files::config_file::tests::TempDir::new();
        let (core, _path, _asks, _dongle, updates) = crate::server::tests::start_with_asks(&dir);
        tokio::spawn(crate::update::run(core.clone(), updates, None));
        let image = dir.0.join("LIVI.AppImage");
        std::fs::write(&image, "abc").unwrap();
        let uploaded = upload_path(&image);
        let socket = dir.0.join("web.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let app = router(core.clone(), image.clone(), upload_path(&image));
        tokio::spawn(async move { axum::serve(listener, app).await });

        let sum = sum_of(&image).unwrap();
        while !ask(&socket, "GET /api/status HTTP/1.1", b"")
            .await
            .contains(&sum)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let page = ask(&socket, "GET / HTTP/1.1", b"").await;
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("livi.local"));
        let status = ask(&socket, "GET /api/status HTTP/1.1", b"").await;
        assert!(status.contains("\"mem\":"), "{status}");

        for path in ["wifi", "bt", "caps"] {
            let answer = ask(&socket, &format!("GET /api/{path} HTTP/1.1"), b"").await;
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        }

        let mut good = head(if ARCH == "x86_64" { 0x3e } else { 0xb7 });
        good.resize(300_000, 7);
        let post =
            |query: &str, origin: &str| format!("POST /api/flash{query} HTTP/1.1\r\n{origin}");
        let refused = ask(
            &socket,
            &post("", "Origin: http://evil.example"),
            &good[..64],
        )
        .await;
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        let refused = ask(&socket, &post("", OWN), &[0; 300_000]).await;
        assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
        let refused = ask(&socket, &post("?sha256=00", OWN), &good).await;
        assert!(refused.contains("damaged"), "{refused}");
        assert!(!uploaded.exists());

        let mut seen = core.hub.watch();
        let taken = ask(&socket, &post("", OWN), &good).await;
        assert!(taken.starts_with("HTTP/1.1 200"), "{taken}");
        seen.wait_for(|s| s.update.phase == UpdatePhase::Ready)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&uploaded).unwrap(), good);
        let busy = ask(&socket, &post("", OWN), &good[..64]).await;
        assert!(busy.starts_with("HTTP/1.1 409"), "{busy}");

        core.ask_update(UpdateAsk::Abort).unwrap();
        seen.wait_for(|s| s.update.phase == UpdatePhase::Error)
            .await
            .unwrap();
        assert!(!uploaded.exists());
        assert_eq!(std::fs::read(&image).unwrap(), b"abc");
    }

    #[tokio::test]
    async fn a_restart_needs_a_yes_on_the_display() {
        let dir = crate::files::config_file::tests::TempDir::new();
        let (core, ..) = crate::server::tests::start_with_asks(&dir);
        let web = |core: &Arc<Core>| Web {
            core: core.clone(),
            image: dir.0.join("LIVI.AppImage"),
            upload: dir.0.join("LIVI.AppImage.upload"),
            sum: OnceCell::new(),
            uploading: Mutex::new(()),
            declined: Mutex::new(None),
        };
        let answer = |accept| {
            let core = core.clone();
            async move {
                core.hub
                    .watch()
                    .wait_for(|s| matches!(s.interaction, Some(Interaction::Restart { .. })))
                    .await
                    .unwrap();
                core.act(Action::AnswerRestart { accept }).await.unwrap();
            }
        };
        let restarts = || core.restart.load(Ordering::SeqCst);

        let late = web(&core);
        let expired = late.confirm_restart(Duration::from_millis(20)).await;
        assert_eq!(expired.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(core.hub.watch().borrow().interaction.is_none());
        core.act(Action::AnswerRestart { accept: true })
            .await
            .unwrap();
        assert!(!restarts(), "an answer after the end counts for nothing");
        let again = late.confirm_restart(ANSWER).await;
        assert_eq!(again.unwrap_err().0, StatusCode::CONFLICT);

        let no = web(&core);
        let (refused, ()) = tokio::join!(no.confirm_restart(ANSWER), answer(false));
        assert_eq!(refused.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(!restarts());

        let yes = web(&core);
        let (confirmed, ()) = tokio::join!(yes.confirm_restart(ANSWER), answer(true));
        assert!(confirmed.is_ok() && restarts());
    }

    #[test]
    fn an_unfinished_upload_leaves_no_file() {
        let dir = crate::files::config_file::tests::TempDir::new();
        let path = upload_path(&dir.0.join("LIVI.AppImage"));
        assert_eq!(path, dir.0.join("LIVI.AppImage.upload"));
        std::fs::write(&path, "x").unwrap();
        drop(Partial {
            path: path.clone(),
            done: false,
        });
        assert!(!path.exists());
    }

    #[test]
    fn the_sum_is_the_one_github_names() {
        let dir = crate::files::config_file::tests::TempDir::new();
        let file = dir.0.join("f");
        std::fs::write(&file, "abc").unwrap();
        assert_eq!(
            sum_of(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

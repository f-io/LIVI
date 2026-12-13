// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use livi_core_proto::LIFELINE_ENV;

pub const RELAUNCH: i32 = 75;

pub struct CoreProcess {
    pid: i32,
    ended: mpsc::Receiver<Option<i32>>,
}

impl CoreProcess {
    fn find_binary() -> io::Result<PathBuf> {
        if let Some(b) = crate::bundle::find() {
            return Ok(b.core());
        }
        let exe = std::env::current_exe()?;
        let next = exe.with_file_name("livi-core");
        if next.is_file() {
            return Ok(next);
        }
        if let Some(repo) = exe
            .ancestors()
            .find(|dir| dir.join("native/Cargo.toml").is_file())
        {
            let out_bin = repo.join("out/bin/livi-core");
            if out_bin.is_file() {
                return Ok(out_bin);
            }
        }
        if let Ok(cwd) = std::env::current_dir()
            && let Some(repo) = cwd
                .ancestors()
                .find(|dir| dir.join("native/Cargo.toml").is_file())
        {
            let out_bin = repo.join("out/bin/livi-core");
            if out_bin.is_file() {
                return Ok(out_bin);
            }
        }
        Ok(next)
    }

    pub fn start(
        planes: &Path,
        on_exit: impl FnOnce(Option<i32>) + Send + 'static,
    ) -> io::Result<Self> {
        let bundle = crate::bundle::find();
        let bin = Self::find_binary()?;
        println!("[gx470-ui] starting {}", bin.display());
        let mut cmd = Command::new(&bin);
        if let Some(b) = &bundle {
            cmd.env("LIVI_RESOURCES", &b.resources);
        }
        let mut child = cmd
            .env("LIVI_NO_UI", "1")
            .env(LIFELINE_ENV, "1")
            .env("LIVI_UI_PLANES", planes)
            .stdin(Stdio::piped())
            .spawn()?;
        let pid = child.id() as i32;
        if let Some(pipe) = child.stdin.take()
            && let Err(e) = crate::log::to_core(pipe)
        {
            eprintln!("[gx470-ui] the log stays on the terminal: {e}");
        }
        let (tx, ended) = mpsc::channel();
        thread::Builder::new()
            .name("core-wait".into())
            .spawn(move || {
                let code = child.wait().ok().and_then(|s| s.code());
                println!("[gx470-ui] core ended ({code:?})");
                let _ = tx.send(code);
                on_exit(code);
            })?;
        Ok(Self { pid, ended })
    }

    pub fn stop(self, wait: Duration) -> Option<i32> {
        if let Ok(code) = self.ended.try_recv() {
            return code;
        }
        // SAFETY: plain signal delivery to the child we started.
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        self.ended.recv_timeout(wait).ok().flatten()
    }
}

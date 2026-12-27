// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::path::PathBuf;

use crate::lockdown::Fault;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Mux(#[from] iap2_usbmux::Error),
    #[error("{what}: {source}")]
    Lockdown { what: String, source: Fault },
    #[error("{0}")]
    Store(#[source] io::Error),
    #[error("write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[cfg(target_os = "ios")]
    #[error("{0}")]
    Remote(String),
    #[error("{0} timed out")]
    Timeout(String),
}

impl Error {
    pub(crate) fn lockdown(what: impl Into<String>) -> impl FnOnce(Fault) -> Self {
        move |source| Self::Lockdown {
            what: what.into(),
            source,
        }
    }
}

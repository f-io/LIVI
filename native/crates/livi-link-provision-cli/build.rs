// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

fn main() {
    println!("cargo:rerun-if-env-changed=LIVI_VERSION");
    println!("cargo:rerun-if-env-changed=LIVI_BUILD");
}

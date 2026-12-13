// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt::Write;

fn main() {
    livi_cfg::emit();
    println!("cargo::rustc-check-cfg=cfg(winit)");
    println!("cargo::rustc-check-cfg=cfg(kms)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if std::env::var_os("CARGO_CFG_LIVI_OS").is_some() {
        println!("cargo::rustc-cfg=kms");
    } else if os != "android" {
        println!("cargo::rustc-cfg=winit");
    }

    slint_build::compile("ui/app.slint").unwrap();

    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../livi-ui/ui/icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".svg").map(str::to_string))
        .collect();
    names.sort();
    let mut table = String::from("pub static ICONS: &[(&str, &[u8])] = &[\n");
    for n in &names {
        let path = dir.join(format!("{n}.svg"));
        writeln!(
            table,
            "    ({n:?}, include_bytes!({:?})),",
            path.display().to_string()
        )
        .unwrap();
    }
    table.push_str("];\n");
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out = out_dir.join("icons.rs");
    std::fs::write(out, table).unwrap();

    let settings_src = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../livi-ui/src/settings_ui.rs");
    println!("cargo:rerun-if-changed={}", settings_src.display());
    let settings_text = std::fs::read_to_string(&settings_src).unwrap();
    let settings_dir = settings_src.parent().unwrap().join("settings_ui");
    let patched = settings_text
        .replace(
            "mod calibrate_touch;",
            &format!(
                "#[path = {:?}]\nmod calibrate_touch;",
                settings_dir.join("calibrate_touch.rs").display().to_string()
            ),
        )
        .replace(
            "mod capture;",
            &format!(
                "#[path = {:?}]\nmod capture;",
                settings_dir.join("capture.rs").display().to_string()
            ),
        )
        .replace(
            "mod render;",
            &format!(
                "#[path = {:?}]\nmod render;",
                settings_dir.join("render.rs").display().to_string()
            ),
        );
    std::fs::write(out_dir.join("settings_ui_gen.rs"), patched).unwrap();

    let keys_src = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../livi-ui/src/keys_ui.rs");
    println!("cargo:rerun-if-changed={}", keys_src.display());
    let keys_text = std::fs::read_to_string(&keys_src).unwrap();
    let keys_patched = keys_text
        .replace("DashState, ", "")
        .replace("telemetry: page == Page::Telemetry,", "telemetry: false,")
        .replace(
            "first: if page == Page::Telemetry {\n            ui.global::<DashState>().get_page_index() <= 0\n        } else {\n            f.get_main_index() <= 0\n        },",
            "first: f.get_main_index() <= 0,",
        );
    std::fs::write(out_dir.join("keys_ui_gen.rs"), keys_patched).unwrap();
}

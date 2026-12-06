// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn stem(file: &Path) -> &str {
    file.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

fn text<'a>(language: &'a Value, key: &str) -> Option<&'a str> {
    language[key].as_str()
}

fn main() {
    println!("cargo:rerun-if-changed=languages.json");
    println!("cargo:rerun-if-changed=locales");
    let dir =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir")).join("locales");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("locales dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();

    let list = std::fs::read_to_string("languages.json").expect("languages.json");
    let languages: Vec<Value> = serde_json::from_str(&list).expect("languages.json is a list");

    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        assert!(
            languages
                .iter()
                .any(|l| text(l, "code") == Some(stem(file))),
            "locales/{}.json has no entry in languages.json",
            stem(file)
        );
    }

    let mut out = String::from("pub const LOCALES: &[Locale] = &[\n");
    for l in &languages {
        let (Some(code), Some(name), Some(english)) =
            (text(l, "code"), text(l, "name"), text(l, "english"))
        else {
            panic!("languages.json entry without code, name or english: {l}");
        };
        let Some(file) = files.iter().find(|f| stem(f) == code) else {
            continue;
        };
        let script = text(l, "script").map_or("None".to_string(), |s| format!("Some(*b{s:?})"));
        writeln!(
            out,
            "    Locale {{ code: {code:?}, name: {name:?}, english: {english:?}, script: {script}, json: include_str!({:?}) }},",
            file.display().to_string()
        )
        .expect("write");
    }
    out.push_str("];\n");
    let target = Path::new(&std::env::var("OUT_DIR").expect("out dir")).join("locales.rs");
    std::fs::write(target, out).expect("locales.rs");
}

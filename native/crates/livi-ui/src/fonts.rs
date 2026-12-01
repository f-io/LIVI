// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use slint::fontique_012::fontique::{
    Blob, Collection, FallbackKey, FamilyId, FontInfo, GenericFamily, Script,
};
use slint::platform::WindowEvent;

const SCRIPTS: [([u8; 4], char); 10] = [
    (*b"Cyrl", 'Д'),
    (*b"Grek", 'Ω'),
    (*b"Hani", '中'),
    (*b"Hira", 'あ'),
    (*b"Kana", 'ア'),
    (*b"Hang", '한'),
    (*b"Arab", 'ع'),
    (*b"Hebr", 'א'),
    (*b"Thai", 'ก'),
    (*b"Deva", 'क'),
];

thread_local! {
    static REGISTERED: RefCell<BTreeSet<String>> = RefCell::default();
    static SHOWN: RefCell<Option<Vec<[u8; 4]>>> = const { RefCell::new(None) };
}

fn covers(info: &FontInfo, data: &[u8], c: char) -> bool {
    info.charmap_index()
        .charmap(data)
        .and_then(|map| map.map(c))
        .is_some_and(|glyph| glyph != 0)
}

fn add(
    collection: &mut Collection,
    data: &[u8],
    fonts: &[(FamilyId, Vec<FontInfo>)],
) -> Vec<[u8; 4]> {
    let mut scripts = Vec::new();
    for (family, infos) in fonts {
        let Some(info) = infos.first() else { continue };
        let covered: Vec<[u8; 4]> = SCRIPTS
            .iter()
            .filter(|(_, c)| covers(info, data, *c))
            .map(|(s, _)| *s)
            .collect();
        for script in &covered {
            let script = Script::from_bytes(*script);
            collection.append_fallbacks(FallbackKey::new(script, None), std::iter::once(*family));
        }
        scripts.extend(covered);
    }
    scripts.sort();
    scripts.dedup();
    scripts
}

fn readable(collection: &mut Collection, script: [u8; 4], probe: char) -> bool {
    let mut families: Vec<FamilyId> = collection
        .fallback_families(FallbackKey::new(Script::from_bytes(script), None))
        .collect();
    families.extend(collection.generic_families(GenericFamily::SansSerif));
    families.into_iter().any(|id| {
        collection.family(id).is_some_and(|family| {
            family.fonts().iter().any(|info| {
                info.load(None)
                    .is_some_and(|blob| covers(info, blob.data(), probe))
            })
        })
    })
}

pub fn shown() -> Vec<[u8; 4]> {
    if let Some(shown) = SHOWN.with_borrow(Clone::clone) {
        return shown;
    }
    let mut collection = slint::fontique_012::shared_collection();
    let shown: Vec<[u8; 4]> = SCRIPTS
        .iter()
        .filter(|(script, probe)| readable(&mut collection, *script, *probe))
        .map(|(script, _)| *script)
        .collect();
    SHOWN.set(Some(shown.clone()));
    shown
}

/// Without system fonts the generic families (monospace...) find no font, Roboto stands in for them.
#[cfg(kms)]
pub fn stand_in_generics() {
    let mut collection = slint::fontique_012::shared_collection();
    let Some(roboto) = collection.family_id("Roboto") else {
        return;
    };
    for generic in [
        GenericFamily::SansSerif,
        GenericFamily::SystemUi,
        GenericFamily::Monospace,
    ] {
        if collection.generic_families(generic).next().is_none() {
            collection.set_generic_families(generic, std::iter::once(roboto));
        }
    }
}

pub fn register(paths: &[String]) -> bool {
    let new: Vec<String> = REGISTERED.with_borrow(|done| {
        paths
            .iter()
            .filter(|p| !done.contains(*p))
            .cloned()
            .collect()
    });
    if new.is_empty() {
        return false;
    }
    let mut collection = slint::fontique_012::shared_collection();
    let mut added = false;
    for path in new {
        REGISTERED.with_borrow_mut(|done| done.insert(path.clone()));
        let blob = match std::fs::read(&path) {
            Ok(data) => Blob::new(Arc::new(data)),
            Err(e) => {
                eprintln!("[ui] font {path}: {e}");
                continue;
            }
        };
        let fonts = collection.register_fonts(blob.clone(), None);
        let scripts = add(&mut collection, blob.data(), &fonts);
        if scripts.is_empty() {
            eprintln!("[ui] {path} covers none of the fallback scripts");
            continue;
        }
        let names: Vec<&str> = scripts
            .iter()
            .filter_map(|s| std::str::from_utf8(s).ok())
            .collect();
        println!("[ui] font {path} registered for {}", names.join(", "));
        added = true;
    }
    if added {
        SHOWN.set(None);
    }
    added
}

#[cfg(target_os = "android")]
const SYSTEM_LANGS: [([u8; 4], &str); 8] = [
    (*b"Hani", "zh-Hans"),
    (*b"Hira", "ja"),
    (*b"Kana", "ja"),
    (*b"Hang", "ko"),
    (*b"Arab", "und-Arab"),
    (*b"Hebr", "und-Hebr"),
    (*b"Thai", "und-Thai"),
    (*b"Deva", "und-Deva"),
];

#[cfg(target_os = "android")]
pub fn system_fallbacks() {
    let shown = shown();
    let missing: Vec<&str> = SYSTEM_LANGS
        .iter()
        .filter(|(script, _)| !shown.contains(script))
        .map(|(_, lang)| *lang)
        .collect();
    if missing.is_empty() {
        return;
    }
    let Ok(xml) = std::fs::read_to_string("/system/etc/fonts.xml") else {
        return;
    };
    let paths: Vec<String> = system_files(&xml, &missing)
        .into_iter()
        .map(|file| format!("/system/fonts/{file}"))
        .collect();
    register(&paths);
}

#[cfg(any(target_os = "android", test))]
fn system_files<'a>(xml: &'a str, langs: &[&str]) -> Vec<&'a str> {
    let mut files = Vec::new();
    for family in xml.split("<family").skip(1) {
        let head = family.split('>').next().unwrap_or_default();
        let Some(lang) = attr(head, "lang") else {
            continue;
        };
        if !lang.split_whitespace().any(|l| langs.contains(&l)) {
            continue;
        }
        let file = family
            .split("<font")
            .nth(1)
            .and_then(|font| font.split_once('>'))
            .and_then(|(_, rest)| rest.split_once("</font>"))
            .map(|(name, _)| name.trim());
        if let Some(file) = file.filter(|f| !f.is_empty() && !files.contains(f)) {
            files.push(file);
        }
    }
    files
}

#[cfg(any(target_os = "android", test))]
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = tag.find(&key)? + key.len();
    tag[start..].split('"').next()
}

pub fn relayout(window: &slint::Window) {
    let scale = window.scale_factor();
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale * 1.0001,
    });
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANDROID_10: &str = r#"<familyset version="23">
    <family name="sans-serif">
        <font weight="400" style="normal">Roboto-Regular.ttf</font>
    </family>
    <family lang="und-Arab" variant="elegant">
        <font weight="400" style="normal">NotoNaskhArabic-Regular.ttf</font>
        <font weight="700" style="normal">NotoNaskhArabic-Bold.ttf</font>
    </family>
    <family lang="zh-Hans">
        <font weight="400" style="normal" index="2">NotoSansCJK-Regular.ttc</font>
    </family>
    <family lang="ja">
        <font weight="400" style="normal" index="0">NotoSansCJK-Regular.ttc</font>
    </family>
    <family lang="ko">
        <font weight="400" style="normal" index="1">NotoSansCJK-Regular.ttc</font>
    </family>
</familyset>"#;

    #[test]
    fn a_missing_script_finds_its_system_file_once() {
        assert_eq!(
            system_files(ANDROID_10, &["ko", "ja", "und-Arab"]),
            ["NotoNaskhArabic-Regular.ttf", "NotoSansCJK-Regular.ttc"]
        );
        assert!(system_files(ANDROID_10, &["und-Thai"]).is_empty());
    }
}

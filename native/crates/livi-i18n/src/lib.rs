// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;

use serde_json::Value;

const EN: &str = include_str!("../locales/en.json");

pub struct Locale {
    pub code: &'static str,
    pub name: &'static str,
    pub english: &'static str,
    pub script: Option<[u8; 4]>,
    pub json: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

pub struct Strings {
    lang: String,
    words: HashMap<String, String>,
    fallback: HashMap<String, String>,
    scripts: Option<Vec<[u8; 4]>>,
    fetches: bool,
}

fn flatten(prefix: &str, value: &Value, out: &mut HashMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, v, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
        }
        _ => {}
    }
}

fn table(json: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        flatten("", &v, &mut out);
    }
    out
}

fn locale(lang: &str) -> Option<&'static Locale> {
    LOCALES.iter().find(|l| l.code == lang)
}

fn source(lang: &str) -> &'static str {
    locale(lang).map_or(EN, |l| l.json)
}

pub fn script(lang: &str) -> Option<[u8; 4]> {
    locale(lang).and_then(|l| l.script)
}

impl Strings {
    pub fn new(lang: &str) -> Self {
        Self {
            lang: lang.to_string(),
            words: table(source(lang)),
            fallback: table(EN),
            scripts: None,
            fetches: true,
        }
    }

    pub fn readable(lang: &str, scripts: &[[u8; 4]]) -> Self {
        let shown = script(lang).is_none_or(|s| scripts.contains(&s));
        Self {
            lang: lang.to_string(),
            words: table(if shown { source(lang) } else { EN }),
            fallback: table(EN),
            scripts: Some(scripts.to_vec()),
            fetches: true,
        }
    }

    pub fn without_fetch(mut self) -> Self {
        self.fetches = false;
        self
    }

    pub fn offers(&self, script: [u8; 4]) -> bool {
        self.fetches || self.shows(script)
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    pub fn scripts(&self) -> Option<&[[u8; 4]]> {
        self.scripts.as_deref()
    }

    pub fn shows(&self, script: [u8; 4]) -> bool {
        self.scripts.as_ref().is_none_or(|s| s.contains(&script))
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.words
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map(String::as_str)
    }

    pub fn t(&self, key: &str, text: &str) -> String {
        self.get(key).unwrap_or(text).to_string()
    }

    pub fn with(&self, key: &str, text: &str, vars: &[(&str, &str)]) -> String {
        let mut s = self.t(key, text);
        for (name, value) in vars {
            s = s.replace(&format!("{{{{{name}}}}}"), value);
        }
        s
    }
}

pub fn cached(lang: &str) -> &'static Strings {
    static CACHE: std::sync::Mutex<Vec<&'static Strings>> = std::sync::Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(strings) = cache.iter().find(|s| s.lang == lang) {
        return strings;
    }
    let strings: &'static Strings = Box::leak(Box::new(Strings::new(lang)));
    cache.push(strings);
    strings
}

impl Default for Strings {
    fn default() -> Self {
        Self::new("en")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_keys_resolve_with_a_fallback() {
        let en = Strings::new("en");
        assert_eq!(en.t("settings.audio", "x"), "Audio");
        assert_eq!(en.t("no.such.key", "Fallback"), "Fallback");
    }

    #[test]
    fn a_language_without_its_script_reads_english() {
        let no_font = Strings::readable("zh", &[*b"Hira"]);
        assert_eq!(no_font.lang(), "zh");
        assert!(!no_font.shows(*b"Hani"));
        assert_eq!(
            no_font.t("settings.audio", "x"),
            Strings::new("en").t("settings.audio", "x")
        );
        assert!(Strings::readable("zh", &[*b"Hani"]).shows(*b"Hani"));
        assert!(no_font.offers(*b"Hani"));
        assert!(
            !Strings::readable("uk", &[])
                .without_fetch()
                .offers(*b"Cyrl")
        );
        assert_eq!(script("uk"), Some(*b"Cyrl"));
        assert!(Strings::new("de").shows(*b"Arab"));
        assert_eq!(script("de"), None);
        assert_eq!(script("zh"), Some(*b"Hani"));
    }

    fn vars(text: &str) -> Vec<&str> {
        let mut out: Vec<&str> = text
            .split("{{")
            .skip(1)
            .filter_map(|rest| rest.split_once("}}").map(|(name, _)| name))
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn every_locale_is_complete() {
        let en = table(EN);
        for &Locale { code, json, .. } in LOCALES {
            assert!(
                serde_json::from_str::<Value>(json).is_ok(),
                "{code}.json is not valid JSON"
            );
            let words = table(json);
            let missing: Vec<_> = en.keys().filter(|k| !words.contains_key(*k)).collect();
            let unknown: Vec<_> = words.keys().filter(|k| !en.contains_key(*k)).collect();
            let empty: Vec<_> = words
                .iter()
                .filter(|(_, v)| v.trim().is_empty())
                .map(|(k, _)| k)
                .collect();
            let placeholders: Vec<_> = en
                .iter()
                .filter(|(k, v)| words.get(*k).is_some_and(|w| vars(w) != vars(v)))
                .map(|(k, _)| k)
                .collect();
            assert!(
                missing.is_empty()
                    && unknown.is_empty()
                    && empty.is_empty()
                    && placeholders.is_empty(),
                "{code}.json: missing {missing:?}, unknown {unknown:?}, empty {empty:?}, placeholders differ in {placeholders:?}"
            );
        }
    }

    fn literal(s: &str) -> Option<(String, &str)> {
        let body = s.trim_start().strip_prefix('"')?;
        let mut chars = body.char_indices();
        let mut out = String::new();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((out, &body[i + 1..])),
                '\\' => match chars.next()?.1 {
                    'n' => out.push('\n'),
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
        None
    }

    fn inline_texts(src: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for call in [".t(", ".with(", "Label::new("] {
            for (at, _) in src.match_indices(call) {
                let rest = &src[at + call.len()..];
                if let Some((key, rest)) = literal(rest)
                    && let Some(rest) = rest.trim_start().strip_prefix(',')
                    && let Some((text, _)) = literal(rest)
                {
                    out.push((key, text));
                }
            }
        }
        out
    }

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn inline_english_matches_en_json() {
        let en = table(EN);
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&crates).unwrap().flatten() {
            if entry.file_name() != "livi-i18n" {
                rust_files(&entry.path().join("src"), &mut files);
            }
        }
        let drift: Vec<_> = files
            .iter()
            .flat_map(|f| inline_texts(&std::fs::read_to_string(f).unwrap_or_default()))
            .filter(|(key, text)| en.get(key).is_some_and(|e| e != text))
            .collect();
        assert!(
            drift.is_empty(),
            "inline text differs from en.json: {drift:?}"
        );
    }

    #[test]
    fn placeholders_are_filled() {
        let en = Strings::new("en");
        assert_eq!(en.with("none", "Hi {{name}}", &[("name", "Ada")]), "Hi Ada");
    }
}

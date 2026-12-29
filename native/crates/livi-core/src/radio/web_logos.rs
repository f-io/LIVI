// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashSet;

use reqwest::{Client, Url};

use super::logos::{Image, MAX_LOGO, Trouble, get, head, image};
use crate::dns;
use crate::radio::Band;
use crate::radio::country::{iso, spelled_out};

const MAX_ANSWER: usize = 1 << 20;
const CANDIDATES: usize = 8;
const PAGES: usize = 3;
const GOOD_PX: u32 = 180;
const LEAST_PX: u32 = 96;
const LEAST_BYTES: usize = 1000;
const MOST_PX: u32 = 4096;

#[derive(serde::Deserialize)]
struct Entry {
    name: String,
    #[serde(default)]
    favicon: String,
    #[serde(default)]
    homepage: String,
}

pub async fn find(
    client: &Client,
    band: Band,
    label: &str,
    country: &str,
) -> Result<Option<Image>, Trouble> {
    let Some(country) = iso(country) else {
        return Ok(None);
    };
    let of_band = |entries, label: &str| match band {
        Band::Dab => by_name(entries, label),
        Band::Fm => (by_whole_name(entries, label), Vec::new()),
    };
    let entries = search(client, label, country).await?;
    let found = best(client, of_band(entries, label)).await;
    let Some((full, region)) = spelled_out(label, country).filter(|_| found.is_none()) else {
        return Ok(found);
    };
    let entries = search(client, &full, country).await?;
    let found = best(client, of_band(entries, &full)).await;
    if found.is_some() {
        return Ok(found);
    }
    let entries = search(client, region, country).await?;
    Ok(best(client, (by_region(entries, &full, region), Vec::new())).await)
}

async fn search(client: &Client, label: &str, country: &str) -> Result<Vec<Entry>, Trouble> {
    let Some(server) = dns::srv("_api._tcp.radio-browser.info").await? else {
        return Ok(Vec::new());
    };
    let url = Url::parse_with_params(
        &format!(
            "https://{}:{}/json/stations/search",
            server.host, server.port
        ),
        [
            ("name", label.trim()),
            ("countrycode", country),
            ("hidebroken", "true"),
            ("order", "votes"),
            ("reverse", "true"),
            ("limit", "300"),
        ],
    )
    .map_err(|e| Trouble::Later(e.to_string()))?;
    let Some(answer) = get(client, url.as_str(), MAX_ANSWER).await? else {
        return Ok(Vec::new());
    };
    serde_json::from_slice(&answer).map_err(|e| Trouble::Later(e.to_string()))
}

async fn best(client: &Client, (same, related): (Vec<Entry>, Vec<Entry>)) -> Option<Image> {
    let mut best = Best::default();
    for url in public(same.iter().map(|e| &e.favicon)).take(CANDIDATES) {
        if best.try_url(client, url).await {
            return best.logo;
        }
    }
    let pages = same.iter().chain(&related).map(|e| &e.homepage);
    for page in public(pages).take(PAGES) {
        let Ok(Some(html)) = head(client, page.as_str(), MAX_ANSWER).await else {
            continue;
        };
        for url in public(touch_icons(&String::from_utf8_lossy(&html), &page)) {
            if best.try_url(client, url).await {
                return best.logo;
            }
        }
    }
    best.logo
}

#[derive(Default)]
struct Best {
    side: u32,
    logo: Option<Image>,
}

impl Best {
    async fn try_url(&mut self, client: &Client, url: Url) -> bool {
        let Ok(Some(data)) = get(client, url.as_str(), MAX_LOGO).await else {
            return false;
        };
        let Some((side, logo)) = image(data).and_then(|i| Some((usable(&i.1)?, i))) else {
            return false;
        };
        if side > self.side {
            self.side = side;
            self.logo = Some(logo);
        }
        self.side >= GOOD_PX
    }
}

fn words(name: &str) -> impl Iterator<Item = String> {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

fn plain(name: &str) -> String {
    words(name).collect()
}

fn distinct(name: &str) -> String {
    const COMMON: [&str; 6] = ["radio", "fm", "dab", "live", "stream", "webradio"];
    words(name)
        .filter(|w| !COMMON.contains(&w.as_str()))
        .collect()
}

fn by_name(entries: Vec<Entry>, label: &str) -> (Vec<Entry>, Vec<Entry>) {
    let (all, own) = (plain(label), distinct(label));
    let (mut same, mut others): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|e| plain(&e.name) == all);
    if own.is_empty() {
        return (same, Vec::new());
    }
    same.extend(others.extract_if(.., |e| distinct(&e.name) == own));
    others.retain(|e| plain(&e.name).starts_with(&all));
    (same, others)
}

fn by_whole_name(mut entries: Vec<Entry>, label: &str) -> Vec<Entry> {
    let all = plain(label);
    entries.retain(|e| plain(&e.name) == all && !distinct(label).is_empty());
    entries
}

fn by_region(mut entries: Vec<Entry>, label: &str, region: &str) -> Vec<Entry> {
    if distinct(label) == distinct(region) {
        return Vec::new();
    }
    entries.retain(|e| {
        let mut name = words(&e.name);
        words(label).all(|w| name.any(|n| n == w))
    });
    entries.sort_by_key(|e| plain(&e.name).len());
    let first = entries.first().map(|e| plain(&e.name)).unwrap_or_default();
    let one = entries.iter().all(|e| plain(&e.name).starts_with(&first));
    if one { entries } else { Vec::new() }
}

fn public(urls: impl Iterator<Item = impl AsRef<str>>) -> impl Iterator<Item = Url> {
    let mut seen = HashSet::new();
    urls.filter_map(|u| Url::parse(u.as_ref()).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .filter(|u| {
            u.domain()
                .is_some_and(|d| d.contains('.') && !d.ends_with(".local"))
        })
        .filter(move |u| seen.insert(u.clone()))
}

fn touch_icons(html: &str, page: &Url) -> std::vec::IntoIter<String> {
    let mut icons: Vec<String> = html
        .split('<')
        .filter(|tag| {
            tag.get(..5)
                .is_some_and(|t| t.eq_ignore_ascii_case("link "))
        })
        .filter_map(|tag| {
            let tag = tag.split('>').next()?;
            let rel = attribute(tag, "rel")?.to_ascii_lowercase();
            let icon = rel.starts_with("apple-touch-icon");
            let href = attribute(tag, "href").filter(|_| icon)?;
            Some(page.join(&href.replace("&amp;", "&")).ok()?.to_string())
        })
        .collect();
    icons.reverse();
    icons.into_iter()
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = tag.split_once(&format!(" {name}="))?;
    let quote = rest.chars().next()?;
    if matches!(quote, '"' | '\'') {
        rest[1..].split(quote).next()
    } else {
        rest.split_whitespace().next()
    }
}

fn usable(data: &[u8]) -> Option<u32> {
    let size = imagesize::blob_size(data).ok()?;
    let short = u32::try_from(size.width.min(size.height)).ok()?;
    let long = u32::try_from(size.width.max(size.height)).ok()?;
    let drawn = data.len() >= LEAST_BYTES;
    (drawn && short >= LEAST_PX && long <= MOST_PX && long <= short * 2).then_some(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            name: name.into(),
            favicon: String::new(),
            homepage: String::new(),
        }
    }

    #[test]
    fn only_the_station_itself_matches() {
        let list = ["JAM FM Black Label", "Jam", "Jam FM", "Jamaica FM"];
        let (same, related) = by_name(list.map(entry).into(), "JAM FM");
        let names = |list: &[Entry]| list.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&same), ["Jam FM", "Jam"]);
        assert_eq!(names(&related), ["JAM FM Black Label"]);
    }

    #[test]
    fn an_fm_name_matches_only_as_a_whole() {
        let names = |label: &str| {
            let list = ["NDR 2", "NDR 2 Niedersachsen", "Radio NDR 2", "Radio"];
            let found = by_whole_name(list.map(entry).into(), label);
            found.into_iter().map(|e| e.name).collect::<Vec<_>>()
        };
        assert_eq!(names("NDR 2"), ["NDR 2"]);
        assert!(names("RADIO").is_empty());
    }

    #[test]
    fn a_short_name_finds_the_only_station_of_its_region() {
        let names = |list: &[&str], label: &str| {
            let list = list.iter().map(|n| entry(n)).collect();
            let found = by_region(list, label, "Hamburg");
            found.into_iter().map(|e| e.name).collect::<Vec<_>>()
        };
        let list = [
            "Rock Antenne Hamburg (AAC)",
            "Rock Antenne Hamburg",
            "Radio Hamburg",
        ];
        assert_eq!(names(&list, "ROCK Hamburg"), [list[1], list[0]]);
        assert!(names(&list, "RADIO Hamburg FM").is_empty());
        assert!(names(&["Radio X Hamburg"], "Radio Hamburg").is_empty());
        let two = ["Rock Antenne Hamburg", "Rock Channel Hamburg"];
        assert!(names(&two, "ROCK Hamburg").is_empty());
    }

    #[test]
    fn addresses_in_the_home_network_are_left_out() {
        let urls = [
            "http://192.168.1.1/x.png",
            "http://localhost/x.png",
            "http://box.local/x.png",
            "ftp://a.org/x.png",
            "https://a.org/x.png",
            "https://a.org/x.png",
        ];
        let left: Vec<_> = public(urls.iter()).map(String::from).collect();
        assert_eq!(left, ["https://a.org/x.png"]);
    }

    #[test]
    fn touch_icons_of_a_page_are_found() {
        let html = r#"<head><link rel="icon" href="/f.ico"><LINK rel='apple-touch-icon' sizes="57x57" href='/a.png'>
            <link href="b.png?x=1&amp;y=2" rel="apple-touch-icon-precomposed"/></head>"#;
        let page = Url::parse("https://a.org/live/").unwrap();
        let icons: Vec<_> = touch_icons(html, &page).collect();
        assert_eq!(
            icons,
            ["https://a.org/live/b.png?x=1&y=2", "https://a.org/a.png"]
        );
    }

    #[test]
    fn small_and_narrow_pictures_are_left_out() {
        let png = |w: u32, h: u32| {
            let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            data.extend(w.to_be_bytes());
            data.extend(h.to_be_bytes());
            data.resize(2000, 0);
            data
        };
        assert_eq!(usable(&png(180, 180)[..900]), None);
        assert_eq!(usable(&png(180, 180)), Some(180));
        assert_eq!(usable(&png(32, 32)), None);
        assert_eq!(usable(&png(600, 120)), None);
        assert_eq!(usable(&png(9000, 9000)), None);
    }
}

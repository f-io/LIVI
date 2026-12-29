// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use tokio::sync::mpsc;

use super::Band;

pub struct Wanted {
    pub band: Band,
    pub id: u32,
    pub name: String,
    pub search: Option<String>,
}

pub type Image = (&'static str, Vec<u8>);

pub enum Found {
    Answer {
        band: Band,
        id: u32,
        logo: Option<Image>,
    },
    Done(Outcome),
}

pub enum Outcome {
    Complete,
    SomeOpen,
    Offline,
}

pub async fn fetch(wanted: Vec<Wanted>, found: mpsc::UnboundedSender<Found>) {
    let outcome = web::fetch(wanted, &found).await;
    let _ = found.send(Found::Done(outcome));
}

#[cfg(not(feature = "net"))]
mod web {
    pub async fn fetch(
        _: Vec<super::Wanted>,
        _: &super::mpsc::UnboundedSender<super::Found>,
    ) -> super::Outcome {
        super::Outcome::Complete
    }
}

#[cfg(feature = "net")]
pub(super) use web::{MAX_LOGO, Trouble, get, head, image};

#[cfg(feature = "net")]
mod web {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use tokio::sync::OnceCell;
    use tokio::task::JoinSet;

    use super::{Band, Found, Image, Outcome, Wanted, mpsc};
    use crate::dns;
    use crate::radio::web_logos;

    const USER_AGENT: &str = "LIVI";
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
    const TIMEOUT: Duration = Duration::from_secs(20);
    const MAX_LIST: usize = 8 << 20;
    pub const MAX_LOGO: usize = 1 << 20;
    const WANTED_PX: u32 = 256;
    const AT_ONCE: usize = 8;

    pub enum Trouble {
        Offline(String),
        Later(String),
    }

    impl From<dns::Error> for Trouble {
        fn from(e: dns::Error) -> Self {
            match e {
                dns::Error::Offline(e) => Trouble::Offline(e),
                dns::Error::Refused(code) => Trouble::Later(format!("DNS error {code}")),
            }
        }
    }

    struct Lookup {
        client: reqwest::Client,
        sites: Cache,
        lists: Cache,
    }

    type Asked = Arc<OnceCell<Option<String>>>;

    #[derive(Default)]
    struct Cache(Mutex<HashMap<String, Asked>>);

    impl Cache {
        fn of(&self, key: &str) -> Asked {
            let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            asked.entry(key.to_string()).or_default().clone()
        }
    }

    pub async fn fetch(wanted: Vec<Wanted>, found: &mpsc::UnboundedSender<Found>) -> Outcome {
        let client = crate::http::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .build();
        let client = match client {
            Ok(client) => client,
            Err(e) => {
                eprintln!("[radio] station logos: {e}");
                return Outcome::Complete;
            }
        };
        let lookup = Arc::new(Lookup {
            client,
            sites: Cache::default(),
            lists: Cache::default(),
        });
        let (mut logos, mut open, total) = (0, 0, wanted.len());
        let mut waiting = wanted.into_iter();
        let mut asked = JoinSet::new();
        let mut ask = |asked: &mut JoinSet<_>| {
            if let Some(w) = waiting.next() {
                let lookup = lookup.clone();
                asked.spawn(async move { lookup.answer(w).await });
            }
        };
        (0..AT_ONCE).for_each(|_| ask(&mut asked));
        while let Some(answer) = asked.join_next().await {
            ask(&mut asked);
            let Ok((Wanted { band, id, name, .. }, logo)) = answer else {
                open += 1;
                continue;
            };
            match logo {
                Ok(logo) => {
                    logos += u32::from(logo.is_some());
                    if found.send(Found::Answer { band, id, logo }).is_err() {
                        return Outcome::Complete;
                    }
                }
                Err(Trouble::Later(e)) => {
                    eprintln!("[radio] station logo {name}: {e}");
                    open += 1;
                }
                Err(Trouble::Offline(e)) => {
                    println!("[radio] station logos wait for a connection: {e}");
                    return Outcome::Offline;
                }
            }
        }
        println!("[radio] station logos: {logos} for {total} stations, {open} open");
        if open == 0 {
            Outcome::Complete
        } else {
            Outcome::SomeOpen
        }
    }

    impl Lookup {
        async fn answer(&self, w: Wanted) -> (Wanted, Result<Option<Image>, Trouble>) {
            let mut logo = self.logo(w.band, &w.name).await;
            if let (Ok(None) | Err(Trouble::Later(_)), Some(label)) = (&logo, &w.search) {
                let country = w.name.rsplit('.').next().unwrap_or_default();
                match web_logos::find(&self.client, w.band, label, country).await {
                    Ok(None) => {}
                    other => logo = other,
                }
            }
            (w, logo)
        }

        async fn logo(&self, band: Band, name: &str) -> Result<Option<Image>, Trouble> {
            let zone = match band {
                Band::Dab => "dab",
                Band::Fm => "fm",
            };
            let Some(owner) = dns::cname(&format!("{name}.{zone}.radiodns.org")).await? else {
                return Ok(None);
            };
            let asked = self.sites.of(&owner);
            let Some(site) = asked.get_or_try_init(|| site(&owner)).await? else {
                return Ok(None);
            };
            let asked = self.lists.of(site);
            let list = asked.get_or_try_init(|| async {
                let url = format!("{site}/radiodns/spi/3.1/SI.xml");
                let list = get(&self.client, &url, MAX_LIST).await?;
                Ok::<_, Trouble>(list.and_then(|l| String::from_utf8(l).ok()))
            });
            let Some(url) = list.await?.as_deref().and_then(|l| logo_url(l, band, name)) else {
                return Ok(None);
            };
            Ok(get(&self.client, &url, MAX_LOGO).await?.and_then(image))
        }
    }

    async fn site(owner: &str) -> Result<Option<String>, dns::Error> {
        for (service, scheme) in [("_radiospi", "https"), ("_radioepg", "http")] {
            if let Some(t) = dns::srv(&format!("{service}._tcp.{owner}")).await? {
                return Ok(Some(format!("{scheme}://{}:{}", t.host, t.port)));
            }
        }
        Ok(None)
    }

    pub fn image(data: Vec<u8>) -> Option<Image> {
        let mime = if data.starts_with(b"\x89PNG") {
            "image/png"
        } else if data.starts_with(b"\xff\xd8") {
            "image/jpeg"
        } else {
            return None;
        };
        Some((mime, data))
    }

    pub async fn get(
        client: &reqwest::Client,
        url: &str,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, Trouble> {
        let data = head(client, url, limit).await?;
        if data.as_ref().is_some_and(|d| d.len() > limit) {
            println!("[radio] {url}: too large");
            return Ok(None);
        }
        Ok(data)
    }

    pub async fn head(
        client: &reqwest::Client,
        url: &str,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, Trouble> {
        let later = |e: reqwest::Error| Trouble::Later(e.to_string());
        let mut res = client.get(url).send().await.map_err(later)?;
        if res.status().is_server_error() {
            return Err(Trouble::Later(format!("{url}: {}", res.status())));
        }
        if !res.status().is_success() {
            println!("[radio] {url}: {}", res.status());
            return Ok(None);
        }
        let mut data = Vec::new();
        while let Some(part) = res.chunk().await.map_err(later)? {
            data.extend_from_slice(&part);
            if data.len() > limit {
                break;
            }
        }
        Ok(Some(data))
    }

    fn is_bearer(id: &str, band: Band, name: &str) -> bool {
        let turned: Vec<&str> = name.rsplit('.').collect();
        match (band, turned.as_slice()) {
            (Band::Dab, _) => id.eq_ignore_ascii_case(&format!("dab:{}", turned.join("."))),
            (Band::Fm, [country, pi, _]) => {
                let programme = format!("fm:{country}.{pi}.");
                id.get(..programme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(&programme))
            }
            _ => false,
        }
    }

    fn logo_url(list: &str, band: Band, name: &str) -> Option<String> {
        let doc = roxmltree::Document::parse(list).ok()?;
        let entry = doc.descendants().filter(|n| n.is("service")).find(|s| {
            s.children().any(|b| {
                b.is("bearer")
                    && b.attribute("id")
                        .is_some_and(|id| is_bearer(id, band, name))
            })
        })?;
        entry
            .descendants()
            .filter(|n| n.is("multimedia"))
            .filter_map(|m| {
                let (w, h) = match m.attribute("type")? {
                    "logo_colour_square" => (32, 32),
                    "logo_colour_rectangle" => (112, 32),
                    "logo_unrestricted" => (size(&m, "width")?, size(&m, "height")?),
                    _ => return None,
                };
                Some(((w == h, fit(w.max(h))), m.attribute("url")?))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, url)| url.to_string())
    }

    fn size(m: &roxmltree::Node, side: &str) -> Option<u32> {
        m.attribute(side)?.parse().ok()
    }

    fn fit(px: u32) -> (bool, i64) {
        let px_rank = i64::from(px);
        if px >= WANTED_PX {
            (true, -px_rank)
        } else {
            (false, px_rank)
        }
    }

    trait Named {
        fn is(&self, name: &str) -> bool;
    }

    impl Named for roxmltree::Node<'_, '_> {
        fn is(&self, name: &str) -> bool {
            self.is_element() && self.tag_name().name() == name
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const LIST: &str = r#"<serviceInformation xmlns="http://www.worlddab.org/schemas/spi/31"><services>
<serviceProvider><mediaDescription><multimedia type="logo_unrestricted" width="600" height="600" url="provider"/></mediaDescription></serviceProvider>
<service><bearer id="dab:de0.10bc.d210.0"/>
<mediaDescription><multimedia type="logo_colour_square" url="32"/></mediaDescription>
<mediaDescription><multimedia type="logo_unrestricted" width="128" height="128" url="128"/></mediaDescription>
<mediaDescription><multimedia type="logo_unrestricted" width="320" height="240" url="wide"/></mediaDescription>
<mediaDescription><multimedia type="logo_unrestricted" width="600" height="600" url="600"/></mediaDescription></service>
<service><bearer id="dab:DE0.10BC.D220.0"/><bearer id="fm:de0.d220.08910"/>
<mediaDescription><multimedia type="logo_colour_square" url="small"/></mediaDescription>
<mediaDescription><multimedia type="logo_unrestricted" width="128" height="128" url="better"/></mediaDescription></service>
</services></serviceInformation>"#;

        #[test]
        fn the_square_logo_nearest_above_the_wanted_size_wins() {
            assert_eq!(
                logo_url(LIST, Band::Dab, "0.d210.10bc.de0").as_deref(),
                Some("600")
            );
            assert_eq!(
                logo_url(LIST, Band::Dab, "0.d220.10bc.de0").as_deref(),
                Some("better")
            );
        }

        #[test]
        fn an_fm_station_is_listed_by_country_and_programme() {
            let url = |name| logo_url(LIST, Band::Fm, name);
            assert_eq!(url("08910.d220.de0").as_deref(), Some("better"));
            assert_eq!(url("09640.d220.de0").as_deref(), Some("better"));
            assert_eq!(url("08910.d210.de0"), None);
            assert_eq!(url("08910.d220.1e0"), None);
        }

        #[test]
        fn an_unlisted_station_has_no_logo() {
            assert_eq!(logo_url(LIST, Band::Dab, "0.d230.10bc.de0"), None);
            assert_eq!(logo_url("no xml", Band::Dab, "0.d210.10bc.de0"), None);
        }
    }
}

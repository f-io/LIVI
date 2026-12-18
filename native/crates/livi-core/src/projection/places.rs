// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fmt::Write;

use livi_core_proto::config::{Config, NavApp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Home,
    Destination,
}

pub fn key_of(page: &str) -> Option<&'static str> {
    match page {
        "home" => Some("navigateHome"),
        "destination" => Some("navigateDestination"),
        _ => None,
    }
}

pub fn route_url(cfg: &Config, place: Place) -> Option<String> {
    let to = address(cfg, place);
    let url = match cfg.nav_app {
        NavApp::AppleMaps => "https://maps.apple.com/directions?destination={address}&mode=driving",
        NavApp::GoogleMaps => "comgooglemaps://?daddr={address}",
        NavApp::Waze => "waze://?q={address}&navigate=yes",
        NavApp::LastUsed => "maps://?daddr={address}",
        NavApp::Custom => cfg.nav_app_url.trim(),
    };
    (!to.is_empty() && !url.is_empty()).then(|| url.replace("{address}", &to))
}

pub fn geo_uri(cfg: &Config, place: Place) -> Option<String> {
    let to = address(cfg, place);
    (!to.is_empty()).then(|| format!("geo:0,0?q={to}"))
}

fn address(cfg: &Config, place: Place) -> String {
    let address = match place {
        Place::Home => &cfg.home_address,
        Place::Destination => &cfg.destination_address,
    };
    encoded(&address.line())
}

fn encoded(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b.into());
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use livi_core_proto::config::{Address, defaults};

    use super::*;

    #[test]
    fn each_app_gets_the_address_in_its_own_url() {
        let mut cfg = defaults();
        cfg.nav_app_url = " my-nav://go/{address} ".into();
        cfg.home_address = Address {
            street: " Große Straße 1 ".into(),
            postal_code: "50667".into(),
            city: "Köln".into(),
            country: String::new(),
        };
        let to = "Gro%C3%9Fe%20Stra%C3%9Fe%201%2C%2050667%20K%C3%B6ln";
        let apple = format!("https://maps.apple.com/directions?destination={to}&mode=driving");
        for (app, url) in [
            (NavApp::AppleMaps, apple),
            (NavApp::GoogleMaps, format!("comgooglemaps://?daddr={to}")),
            (NavApp::Waze, format!("waze://?q={to}&navigate=yes")),
            (NavApp::LastUsed, format!("maps://?daddr={to}")),
            (NavApp::Custom, format!("my-nav://go/{to}")),
        ] {
            cfg.nav_app = app;
            assert_eq!(route_url(&cfg, Place::Home), Some(url));
        }
        assert_eq!(route_url(&cfg, Place::Destination), None);
        assert_eq!(geo_uri(&cfg, Place::Home), Some(format!("geo:0,0?q={to}")));
        assert_eq!(geo_uri(&cfg, Place::Destination), None);
    }
}

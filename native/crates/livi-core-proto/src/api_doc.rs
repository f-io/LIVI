// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};

use crate::signals::{REPORTED, WRITABLE};
use crate::vss::{self, SIGNALS, Signal};

const CONFIG: &str = include_str!("config.rs");
const OVERLAY: &str = include_str!("../vss/livi-overlay.json");

fn described(prefix: &str, node: &Map<String, Value>, out: &mut BTreeMap<String, String>) {
    for (name, child) in node {
        let path = format!("{prefix}{name}");
        if let Some(children) = child.get("children").and_then(Value::as_object) {
            described(&format!("{path}."), children, out);
        } else if let Some(text) = child.get("description").and_then(Value::as_str) {
            out.insert(path, text.to_string());
        }
    }
}

fn kind(s: &Signal) -> String {
    let datatype = format!("{:?}", s.datatype).to_lowercase();
    if s.array {
        format!("{datatype}[]")
    } else {
        datatype
    }
}

fn access(path: &str) -> &'static str {
    match (REPORTED.contains(&path), WRITABLE.contains(&path)) {
        (true, true) => "rw",
        (true, false) => "r",
        (false, true) => "w",
        (false, false) => "",
    }
}

fn values(s: &Signal) -> String {
    let number = |n: f64| n.to_string();
    if !s.enums.is_empty() {
        return s
            .enums
            .iter()
            .map(|(name, v)| format!("{v} `{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
    }
    if !s.allowed.is_empty() {
        return s
            .allowed
            .iter()
            .map(|a| format!("`{a}`"))
            .collect::<Vec<_>>()
            .join(", ");
    }
    match (s.min, s.max) {
        (Some(min), Some(max)) => format!("{} to {}", number(min), number(max)),
        (Some(min), None) => format!("from {}", number(min)),
        (None, Some(max)) => format!("up to {}", number(max)),
        (None, None) => String::new(),
    }
}

fn table(rows: &[Vec<String>]) -> String {
    let columns = rows[0].len();
    let widths: Vec<usize> = (0..columns)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    let line = |cells: &[String]| {
        let padded = (0..columns).map(|c| format!("{:w$}", cells[c], w = widths[c]));
        format!("| {} |\n", padded.collect::<Vec<_>>().join(" | "))
    };
    let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push_str(&line(row));
        if i == 0 {
            out.push_str(&line(&rule));
        }
    }
    out
}

fn keys() -> Vec<String> {
    let head = "pub struct KeyBindings {";
    let body = &CONFIG[CONFIG.find(head).expect("KeyBindings is gone") + head.len()..];
    let body = &body[..body.find("\n}").unwrap_or(body.len())];
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("pub ")?.split(':').next())
        .map(|snake| {
            let mut out = String::new();
            let mut upper = false;
            for c in snake.chars() {
                if c == '_' {
                    upper = true;
                } else if upper {
                    out.extend(c.to_uppercase());
                    upper = false;
                } else {
                    out.push(c);
                }
            }
            out
        })
        .collect()
}

fn document() -> String {
    let overlay: Value = serde_json::from_str(OVERLAY).expect("the overlay is JSON");
    let mut texts = BTreeMap::new();
    described("", overlay.as_object().expect("an object"), &mut texts);
    let head = ["Signal", "Kind", "LIVI", "Type", "Unit", "Values"].map(String::from);
    let row = |s: &Signal| {
        vec![
            format!("`{}`", s.path),
            format!("{:?}", s.kind).to_lowercase(),
            access(s.path).to_string(),
            kind(s),
            s.unit.unwrap_or_default().to_string(),
            values(s),
        ]
    };
    let mut livi = vec![head.to_vec()];
    livi[0].push("Meaning".into());
    let mut standard = vec![head.to_vec()];
    for s in &SIGNALS {
        match texts.get(s.path) {
            Some(text) => {
                let mut r = row(s);
                r.push(text.clone());
                livi.push(r);
            }
            None => standard.push(row(s)),
        }
    }
    let mut doc = format!(
        "# API\n\n\
         The API implements \
         [COVESA VSS {version}](https://covesa.github.io/vehicle_signal_specification/) and adds \
         missing signals through LIVI's own overlay, all in VSS units. It is served over \
         [COVESA VISS 3.3](https://github.com/COVESA/vehicle-information-service-specification) \
         on port 6443.\n\n\
         - WebSocket: `wss://livi.local:6443` with the subprotocol `VISSv3`\n\
         - HTTPS: `https://livi.local:6443`\n\
         - Shell: `livi-core api`\n\n\
         Values are sent as strings, as required by VISS, and timestamped on reception.\n\n\
         Reading needs no token. Setting an actuator needs a token with the `actuate` scope.\n\n\
         ## Sending car data to LIVI\n\n\
         VISS can only set actuators, so sensor values such as `Vehicle.Speed` cannot be written \
         over VISS. There are three ways to send them to LIVI:\n\n\
         - HTTPS: `POST /_livi/feed` with a JSON object of paths and values, for example \
         `{{\"Vehicle.Speed\":73}}`. It needs a token with the `provide` scope. `null` clears a \
         value.\n\
         - Shell: `livi-core api publish Vehicle.Speed=73`, which uses the same endpoint.\n\
         - KUKSA: LIVI can read the values from a \
         [KUKSA](https://eclipse-kuksa.github.io/kuksa-website/) broker on your network. The \
         broker has to know LIVI's signals: load `vss-{version}.json` and `livi-overlay.json` \
         from `native/crates/livi-core-proto/vss` with `--vss`.\n\n\
         LIVI checks every value against the signal's type, range and allowed values. Unknown \
         signals and invalid values are rejected, the rest of a feed still applies.\n\n\
         ## Certificate and tokens\n\n\
         To use your own certificate, for example one from your fleet's CA, put `api/tls/cert.pem` \
         and `api/tls/key.pem` into LIVI's data folder (`~/.config/LIVI` on Linux). Otherwise \
         LIVI creates its own key on the first start and a self-signed certificate on every \
         start. Clients then trust it by its pin. LIVI writes the pin to the log, and \
         `livi-core api pin` prints it.\n\n\
         Tokens are JWTs, the same as in KUKSA. The `aud` claim must contain `livi`, so a token \
         with `[\"kuksa.val\",\"livi\"]` works for both. The `scope` claim can contain `read`, \
         `actuate` and `provide`. Each scope can be limited to a branch, for example \
         `actuate:Vehicle.Cabin.HVAC`.\n\n\
         To use your own token issuer, put its public keys (`*.pub`) into `api/jwt`. LIVI then \
         only accepts tokens signed with those keys and issues none itself. Otherwise LIVI \
         creates its own key pair, and `livi-core api token <scope>` issues tokens.\n\n\
         On Android and iOS, create the token under Settings > General > Connections > API. It \
         can set actuators and send car data until you delete it.\n\n\
         ## Examples\n\n\
         WebSocket:\n\n\
         ```json\n\
         {{\"action\":\"get\",\"path\":\"Vehicle.Speed\",\"requestId\":\"1\"}}\n\
         {{\"action\":\"subscribe\",\"path\":\"Vehicle.Speed\",\"filter\":{{\"variant\":\"timebased\",\"parameter\":{{\"period\":\"1000\"}}}},\"requestId\":\"2\"}}\n\
         {{\"action\":\"set\",\"path\":\"Vehicle.Cabin.Infotainment.HMI.CurrentPage\",\"value\":\"/media\",\"authorization\":\"<token>\",\"requestId\":\"3\"}}\n\
         ```\n\n\
         Every subscription needs a `timebased` filter (updates at a fixed interval) or a \
         `change` filter (updates when the value changes). The `paths` filter selects several signals in \
         one request.\n\n\
         HTTPS:\n\n\
         ```bash\n\
         curl -k --pinnedpubkey sha256//... https://livi.local:6443/Vehicle/Speed\n\
         curl -k --pinnedpubkey sha256//... -H \"Authorization: Bearer <token>\" -d '{{\"value\":\"/media\"}}' https://livi.local:6443/Vehicle/Cabin/Infotainment/HMI/CurrentPage\n\
         curl -k --pinnedpubkey sha256//... -H \"Authorization: Bearer <token>\" -d '{{\"Vehicle.Speed\":73}}' https://livi.local:6443/_livi/feed\n\
         ```\n\n\
         `POST /` reads or sets several signals at once.\n\n\
         Shell:\n\n\
         ```bash\n\
         livi-core api get Vehicle.Speed\n\
         livi-core api set Vehicle.Cabin.Infotainment.HMI.CurrentPage=/media\n\
         livi-core api publish Vehicle.Speed=73\n\
         livi-core api publish Vehicle.Powertrain.FuelSystem.RelativeLevel=4 Vehicle.Powertrain.Range=38000\n\
         livi-core api publish Vehicle.CurrentLocation.Latitude=53.5912 Vehicle.CurrentLocation.Longitude=10.015\n\
         livi-core api publish Vehicle.Speed=73 --to livi.local:6443 --pin sha256//... --token <token>\n\
         ```\n\n\
         ## Pages\n\
         \n\
         `HMI.CurrentPage` opens a page and reports the one that is open.\n\
         \n\
         | Page                | Opens                                               |\n\
         | ------------------- | --------------------------------------------------- |\n\
         | `/projection`       | carplay or android auto                             |\n\
         | `/media`            | Media                                               |\n\
         | `/media/sources`    | Source selection                                    |\n\
         | `/media/phone`      | Phone                                               |\n\
         | `/media/dabplus`    | DAB+                                                |\n\
         | `/media/fm`         | FM                                                  |\n\
         | `/media/line`       | AUX                                                 |\n\
         | `/media/cd`         | CD                                                  |\n\
         | `/media/usb/<name>` | USB drive with that name                            |\n\
         | `/media/local`      | Local folders                                       |\n\
         | `/dashboard`        | Dashboard                                           |\n\
         | `/camera`           | Camera                                              |\n\
         | `/settings`         | Settings, or one of its pages as `/settings/<page>` |\n\
         \n\
         `/projection/<app>` also opens an app on the phone:\n\
         \n\
         | Page                        | carplay     | android auto |\n\
         | --------------------------- | ----------- | ------------ |\n\
         | `/projection/nowplaying`    | Now Playing | Media        |\n\
         | `/projection/music`         | Apple Music | Media        |\n\
         | `/projection/podcasts`      | Podcasts    | Media        |\n\
         | `/projection/spotify`       | Spotify     |              |\n\
         | `/projection/map`           | Apple Maps  | Navigation   |\n\
         | `/projection/maps`          | Navigation  | Navigation   |\n\
         | `/projection/comgooglemaps` | Google Maps | Navigation   |\n\
         | `/projection/waze`          | Waze        | Navigation   |\n\
         | `/projection/mobilephone`   | Phone       | Phone        |\n\
         | `/projection/home`          | Route       | Navigation   |\n\
         | `/projection/destination`   | Route       | Navigation   |\n\
         \n\
         - carplay: LIVI sends the part after `/projection/` to the iPhone as a URL. This opens \
         every app whose URL scheme carplay accepts. A destination is part of that URL, in the \
         form the app expects, with spaces as `%20` and commas as `%2C`.\n\
         - android auto: opens Media, Navigation, Phone or Radio (`/projection/radio`). The phone \
         picks the app. Single apps and destinations are not supported.\n\
         - `/projection/home` and `/projection/destination` use the address and navigation app from \
         Settings > Car > Destinations. A custom app is a URL with `{{address}}` in place of the \
         address. Without an address nothing happens. android auto only opens Navigation.\n\
         \n\
         ```bash\n\
         livi-core api set Vehicle.Cabin.Infotainment.HMI.CurrentPage=/media/dabplus\n\
         livi-core api set Vehicle.Cabin.Infotainment.HMI.CurrentPage=/projection/nowplaying\n\
         livi-core api set 'Vehicle.Cabin.Infotainment.HMI.CurrentPage=/projection/https://maps.apple.com/directions?destination=Jungfernstieg%201%2C%20Hamburg&mode=driving'\n\
         livi-core api set 'Vehicle.Cabin.Infotainment.HMI.CurrentPage=/projection/comgooglemaps://?daddr=Jungfernstieg%201%2C%20Hamburg'\n\
         livi-core api set 'Vehicle.Cabin.Infotainment.HMI.CurrentPage=/projection/waze://?q=Jungfernstieg%201%2C%20Hamburg&navigate=yes'\n\
         ```\n\
         \n\
         ## How LIVI uses the signals\n\n\
         ### Sources\n\n\
         - With a KUKSA broker, LIVI provides the signals it reports and reads all others from \
         the broker.\n\
         - LIVI accepts writes to its actuators via `Actuate`, including `HMI.Key` and \
         `HMI.CurrentPage`.\n\
         - A change to one of the car's actuators, for example the climate, goes to the broker \
         as `Actuate`, only if it differs from what the car reports. LIVI shows it at once \
         and follows what the car reports later.\n\
         - If the broker rejects the `Actuate`, LIVI falls back to the last known value.\n\
         - With LIVI's own GPS on, LIVI is the only source for `CurrentLocation`. With it off, \
         LIVI uses the position from the car or the API.\n\n\
         ### LIVI's own state\n\n\
         - The LIVI column marks LIVI's own signals: `r` read-only, `rw` also settable, `w` set \
         only.\n\
         - `Media.Played.Source` is `UNKNOWN` for a phone, VSS has no value for it yet. \
         `.Source` of `SmartphoneProjection` and `SmartphoneScreenMirroring` is `USB` or \
         `WIFI`.\n\
         - `Media.Played.PlaybackRate` is 1 while playing and 0 while paused.\n\
         - `Media.Played.ArtworkURI` and `Navigation.Guidance.ImageURI` are paths on this server, \
         for example `https://livi.local:6443/_livi/image/...`. They return the image itself.\n\
         - `Navigation.Guidance` carries the route guidance of carplay and android auto.\n\
         - `Navigation.Route` carries the route an iPhone shares with the car. It stays empty \
         without consent on the phone, or if the app or the region does not support it.\n\
         - `Navigation.SharedDestination` carries the last destination an iPhone sent to the car.\n\
         - A list such as `Navigation.Guidance.Maneuvers` is an array of strings, each one a \
         JSON object.\n\
         - `LowVoltageSystemState` changing to `OFF` saves the last source and its position for the \
         next start. Shutting LIVI down does the same.\n\n\
         ### Display\n\n\
         - `DriverSide` and `PassengerSide` map to left or right by the driving side set in \
         LIVI.\n\
         - Gear: `SelectedGear`. `GearChangeMode` `MANUAL` shows M1, M2 … In D, `CurrentGear` \
         is added, for example D3. `PerformanceMode` `SPORT` shows S, `SNOW` shows W.\n\
         - `HMI.DayNightMode` sets all four surfaces. `Main.Ui`, `Main.Map`, `Cluster.Ui` and \
         `Cluster.Map` set one each and win in the same write.\n\
         - `HMI.IsDarkMode` is the theme of LIVI's own UI, independent of day and night.\n\n\
         ```bash\n\
         livi-core api publish Vehicle.Cabin.Infotainment.HMI.DayNightMode=DAY Vehicle.Cabin.Infotainment.HMI.Cluster.Ui.DayNightMode=NIGHT Vehicle.Cabin.Infotainment.HMI.Cluster.Map.DayNightMode=NIGHT\n\
         livi-core api publish Vehicle.Cabin.Infotainment.HMI.DayNightMode=NIGHT Vehicle.Cabin.Infotainment.HMI.Main.Map.DayNightMode=DAY\n\
         livi-core api publish Vehicle.Cabin.Infotainment.HMI.IsDarkMode=true\n\
         ```\n\n\
         - `HMI.Notification` shows a notification in the cluster, with carplay Ultra and a car \
         maker theme only. It stays until `IsOpen` is set to false or Enter closes it. \
         `Symbol` is an SF Symbol or the name of a PNG in `~/.config/LIVI/carplay-images`.\n\n\
         ```bash\n\
         livi-core api publish Vehicle.Cabin.Infotainment.HMI.Notification.Title=Frost Vehicle.Cabin.Infotainment.HMI.Notification.Text=\"Icy roads\" Vehicle.Cabin.Infotainment.HMI.Notification.Symbol=snowflake Vehicle.Cabin.Infotainment.HMI.Notification.IsOpen=true\n\
         livi-core api publish Vehicle.Cabin.Infotainment.HMI.Notification.Title=LIVI Vehicle.Cabin.Infotainment.HMI.Notification.Symbol=example Vehicle.Cabin.Infotainment.HMI.Notification.IsOpen=true\n\
         ```\n\n\
         ## LIVI signals\n\n\
         The overlay [livi-overlay.json](native/crates/livi-core-proto/vss/livi-overlay.json) adds \
         signals that are not available in VSS {version}.\n\n",
        version = vss::VERSION
    );
    doc.push_str(&table(&livi));
    doc.push_str(
        "\n## Keys\n\n\
         `Vehicle.Cabin.Infotainment.HMI.Key` takes the name of a key binding, case-sensitive. \
         When carplay or android auto is in the foreground, the key goes to the phone. When LIVI \
         is in the foreground, the navigation keys control LIVI's UI.\n\n",
    );
    for key in keys() {
        doc.push_str(&format!("- `{key}`\n"));
    }
    doc.push_str(&format!("\n## VSS {} signals\n\n", vss::VERSION));
    doc.push_str(&table(&standard));
    doc.push_str(
        "\n---\n\nGenerated from `native/crates/livi-core-proto` with `LIVI_WRITE_DOCS=1 cargo test -p \
         livi-core-proto`.\n",
    );
    doc
}

#[test]
fn api_md_is_current() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../API.md");
    let doc = document();
    if std::env::var_os("LIVI_WRITE_DOCS").is_some() {
        std::fs::write(&path, &doc).unwrap();
        return;
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        kept == doc,
        "API.md is stale, LIVI_WRITE_DOCS=1 cargo test -p livi-core-proto writes it anew"
    );
}

#[test]
fn every_livi_signal_says_what_it_means() {
    let overlay: Value = serde_json::from_str(OVERLAY).unwrap();
    let mut texts = BTreeMap::new();
    described("", overlay.as_object().unwrap(), &mut texts);
    for path in texts.keys() {
        assert!(vss::signal(path).is_some(), "{path}");
    }
    fn leaves(node: &Map<String, Value>) -> usize {
        node.values()
            .map(
                |child| match child.get("children").and_then(Value::as_object) {
                    Some(children) => leaves(children),
                    None => 1,
                },
            )
            .sum()
    }
    assert_eq!(texts.len(), leaves(overlay.as_object().unwrap()));
}

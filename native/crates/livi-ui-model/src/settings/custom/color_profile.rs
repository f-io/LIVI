// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::message::Action;
use livi_core_proto::state;
use serde_json::Value;

use crate::i18n::Strings;
use crate::settings::custom::files::Wanted;
use crate::settings::custom::info;
use crate::settings::node::Screen;
use crate::settings::view::{Local, Row, RowKind, Tool};

pub fn rows(screen: Screen, state: &Value, t: &Strings) -> Vec<Row> {
    let (key, screen) = match screen {
        Screen::Main => ("main", state::Screen::Main),
        Screen::Cluster => ("cluster", state::Screen::Cluster),
        Screen::Aux => ("aux", state::Screen::Aux),
    };
    let name = state["config"]["displayProfile"][key]["name"]
        .as_str()
        .unwrap_or("");
    let mut rows = Vec::new();
    if !name.is_empty() {
        rows.push(Row {
            kind: RowKind::Item,
            label: t.t("settings.colorProfile", "Color Profile"),
            value: name.into(),
            enabled: true,
            tools: vec![Tool {
                icon: "Close",
                label: t.t("settings.remove", "Remove"),
                on: false,
                tint: None,
                enabled: true,
                action: Action::RemoveColorProfile { screen },
                switch: false,
            }],
            ..Row::default()
        });
    }
    rows.push(Row {
        kind: RowKind::Button,
        label: t.t("settings.colorProfileFile", "ICC Profile"),
        button: t.t("settings.import", "Import"),
        outlined: true,
        enabled: true,
        local: Some(Local::Browse(Wanted::ColorProfile(screen))),
        ..Row::default()
    });
    if let Some(error) = state["system"]["colorProfileError"][key].as_str() {
        rows.push(info(
            t.t("settings.colorProfileError", "Import failed"),
            None,
            error.into(),
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_loaded_profile_can_be_removed_or_replaced() {
        let t = Strings::default();
        let none = rows(Screen::Cluster, &json!({ "config": {} }), &t);
        assert_eq!(none.len(), 1);
        assert_eq!(
            none[0].local,
            Some(Local::Browse(Wanted::ColorProfile(state::Screen::Cluster)))
        );
        let state = json!({
            "config": { "displayProfile": { "cluster": { "name": "Panel.icc", "table": "1f.lut" } } },
            "system": { "colorProfileError": { "main": null, "cluster": "no" } }
        });
        assert_eq!(rows(Screen::Main, &state, &t).len(), 1);
        let set = rows(Screen::Cluster, &state, &t);
        assert_eq!(set.len(), 3);
        assert_eq!(set[0].value, "Panel.icc");
        assert_eq!(
            set[0].tools[0].action,
            Action::RemoveColorProfile {
                screen: state::Screen::Cluster
            }
        );
    }
}

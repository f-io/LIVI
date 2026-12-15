// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::message::Action;
use serde_json::Value;

use crate::i18n::Strings;
use crate::interaction::Confirm;
use crate::settings::custom::mono;
use crate::settings::view::{Local, Row, RowKind};

fn button(label: String, text: String, outlined: bool) -> Row {
    Row {
        kind: RowKind::Button,
        label,
        button: text,
        outlined,
        enabled: true,
        ..Row::default()
    }
}

pub fn rows(state: &Value, t: &Strings) -> Vec<Row> {
    let label = t.t("settings.apiToken", "Token");
    let Some(token) = state["apiToken"].as_str() else {
        return vec![Row {
            action: Some(Action::CreateApiToken),
            ..button(label, t.t("settings.apiCreate", "Create"), false)
        }];
    };
    let delete = t.t("settings.apiDelete", "Delete token");
    let remove = t.t("settings.remove", "Remove");
    vec![
        mono(label, token.into()),
        Row {
            local: Some(Local::Copy(token.into())),
            ..button(
                t.t("settings.apiCopy", "Copy token"),
                t.t("settings.copy", "Copy"),
                false,
            )
        },
        Row {
            local: Some(Local::Confirm(Confirm {
                title: delete.clone(),
                message: t.t(
                    "settings.apiDeleteConfirm",
                    "Apps using this token can no longer control LIVI.",
                ),
                yes: remove.clone(),
                action: Action::DeleteApiToken,
                then_open: "general/connections/api",
            })),
            ..button(delete, remove, true)
        },
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_token_is_created_then_copied_or_deleted() {
        let t = Strings::default();
        let none = rows(&json!({ "apiToken": null }), &t);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0].action, Some(Action::CreateApiToken));
        let r = rows(&json!({ "apiToken": "a.b.c" }), &t);
        assert_eq!(r[0].value, "a.b.c");
        assert_eq!(r[1].local, Some(Local::Copy("a.b.c".into())));
        let Some(Local::Confirm(ask)) = &r[2].local else {
            panic!("deleting asks first");
        };
        assert_eq!(ask.action, Action::DeleteApiToken);
    }
}

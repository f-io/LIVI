// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::message::Action;
use livi_core_proto::state::{Interaction, UPDATE_ABORTED, Update, UpdatePhase};
use livi_i18n::Strings;

#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Request(Interaction),
    Update(Update),
    Confirm(Confirm),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    pub yes: String,
    pub action: Action,
    pub then_open: &'static str,
}

impl Ask {
    pub fn key(&self) -> String {
        match self {
            Ask::Request(Interaction::Pairing { id, .. }) => format!("pairing:{id}"),
            Ask::Request(Interaction::Restart { .. }) => "restart".into(),
            Ask::Update(u) => format!("update:{:?}", u.phase),
            Ask::Confirm(c) => format!("confirm:{}:{}", c.title, c.message),
        }
    }
}

#[derive(Debug, Default)]
pub struct Asks {
    flying: bool,
    confirm: Option<Confirm>,
}

impl Asks {
    pub fn next(&mut self, interaction: Option<&Interaction>, update: &Update) -> Option<Ask> {
        let update = match update.phase {
            UpdatePhase::Idle => {
                self.flying = false;
                None
            }
            UpdatePhase::Error => self.flying.then(|| Ask::Update(update.clone())),
            _ => {
                self.flying = true;
                Some(Ask::Update(update.clone()))
            }
        };
        interaction
            .cloned()
            .map(Ask::Request)
            .or_else(|| self.confirm.clone().map(Ask::Confirm))
            .or(update)
    }

    pub fn dismiss(&mut self) {
        self.flying = false;
        self.confirm = None;
    }

    pub fn confirm(&mut self, confirm: Confirm) {
        self.confirm = Some(confirm);
    }

    pub fn cancel(&mut self) -> bool {
        self.confirm.take().is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Send(Action),
    Dismiss,
    Do(Action, &'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub outlined: bool,
    pub enabled: bool,
    pub act: Act,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InteractionView {
    pub title: String,
    pub message: String,
    pub code: String,
    pub progress: Option<f32>,
    pub detail: String,
    pub hint: String,
    pub alert: bool,
    pub choices: Vec<Choice>,
    pub close_in: Option<u32>,
}

pub fn view(ask: &Ask, t: &Strings) -> InteractionView {
    match ask {
        Ask::Request(Interaction::Pairing {
            id, name, passkey, ..
        }) => InteractionView {
            title: t.t("interaction.pairingTitle", "Pairing Request"),
            message: t.with(
                "interaction.pairingMessage",
                "{{name}} wants to pair",
                &[("name", name)],
            ),
            code: passkey.map(code).unwrap_or_default(),
            hint: if passkey.is_some() {
                t.t(
                    "interaction.pairingHint",
                    "Pair only if the other device shows the same code",
                )
            } else {
                String::new()
            },
            choices: vec![
                choice(
                    t.t("interaction.decline", "Decline"),
                    true,
                    true,
                    Act::Send(Action::AnswerPairing {
                        id: *id,
                        accept: false,
                    }),
                ),
                choice(
                    t.t("interaction.pair", "Pair"),
                    false,
                    true,
                    Act::Send(Action::AnswerPairing {
                        id: *id,
                        accept: true,
                    }),
                ),
            ],
            ..InteractionView::default()
        },
        Ask::Request(Interaction::Restart { host, seconds }) => {
            let restart = if *host {
                t.t("settings.restartSystem", "Restart System")
            } else {
                t.t("interaction.restartLivi", "Restart LIVI")
            };
            let answer = |accept| Act::Send(Action::AnswerRestart { accept });
            InteractionView {
                title: restart.clone(),
                message: t.t("interaction.restartMessage", "Requested from livi.local"),
                choices: vec![
                    choice(
                        t.t("interaction.decline", "Decline"),
                        true,
                        true,
                        answer(false),
                    ),
                    choice(restart, false, true, answer(true)),
                ],
                close_in: Some(*seconds),
                ..InteractionView::default()
            }
        }
        Ask::Update(u) => update(u, t),
        Ask::Confirm(c) => InteractionView {
            title: c.title.clone(),
            message: c.message.clone(),
            choices: vec![
                choice(t.t("interaction.no", "No"), true, true, Act::Dismiss),
                choice(
                    c.yes.clone(),
                    false,
                    true,
                    Act::Do(c.action.clone(), c.then_open),
                ),
            ],
            ..InteractionView::default()
        },
    }
}

fn update(u: &Update, t: &Strings) -> InteractionView {
    if u.phase == UpdatePhase::Error && u.error.as_deref() == Some(UPDATE_ABORTED) {
        return InteractionView {
            title: t.t("settings.softwareUpdate", "Software Update"),
            message: t.t("softwareUpdate.aborted", "Aborted by user"),
            close_in: Some(3),
            ..InteractionView::default()
        };
    }
    let phase = u.phase;
    let pct = (phase == UpdatePhase::Download && u.total > 0.0)
        .then(|| (u.received / u.total * 100.0).round());
    let (key, text) = match phase {
        UpdatePhase::Download => ("downloading", "Downloading"),
        UpdatePhase::Ready => ("readyToInstall", "Ready to install"),
        UpdatePhase::Installing => ("installing", "Installing"),
        UpdatePhase::Relaunching => ("relaunching", "Relaunching"),
        UpdatePhase::Error => ("error", "Error"),
        UpdatePhase::Idle => ("starting", "Starting…"),
    };
    let (hint, alert) = match phase {
        UpdatePhase::Error => (
            u.error
                .clone()
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| t.t("softwareUpdate.updateFailed", "Update failed")),
            true,
        ),
        UpdatePhase::Installing | UpdatePhase::Relaunching => (
            t.t(
                "softwareUpdate.restartsAutomaticallyWhenDone",
                "Restarts automatically when done.",
            ),
            false,
        ),
        _ => (String::new(), false),
    };
    let can_abort = match phase {
        UpdatePhase::Download => pct.is_none_or(|v| v < 100.0),
        UpdatePhase::Ready => true,
        _ => false,
    };
    let mut choices = Vec::new();
    if phase == UpdatePhase::Error {
        choices.push(choice(
            t.t("softwareUpdate.close", "Close"),
            true,
            true,
            Act::Dismiss,
        ));
    } else {
        choices.push(choice(
            t.t("softwareUpdate.abort", "Abort"),
            true,
            can_abort,
            Act::Send(Action::AbortUpdate),
        ));
    }
    if phase == UpdatePhase::Ready {
        choices.push(choice(
            t.t("softwareUpdate.installNow", "Install now"),
            false,
            true,
            Act::Send(Action::InstallUpdate),
        ));
    }
    InteractionView {
        title: t.t("settings.softwareUpdate", "Software Update"),
        message: t.t(&format!("softwareUpdate.{key}"), text),
        progress: (phase != UpdatePhase::Error).then(|| pct.map_or(0.0, |v| v as f32 / 100.0)),
        detail: pct
            .map(|v| format!("{v}% · {} / {}", human(u.received), human(u.total)))
            .unwrap_or_default(),
        hint,
        alert,
        choices,
        ..InteractionView::default()
    }
}

fn choice(label: String, outlined: bool, enabled: bool, act: Act) -> Choice {
    Choice {
        label,
        outlined,
        enabled,
        act,
    }
}

fn code(passkey: u32) -> String {
    let digits = format!("{passkey:06}");
    format!("{} {}", &digits[..3], &digits[3..])
}

fn human(n: f64) -> String {
    if n >= 1024.0 * 1024.0 {
        format!("{:.1} MB", n / (1024.0 * 1024.0))
    } else {
        format!("{} KB", (n / 1024.0).round())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing(passkey: Option<u32>) -> Interaction {
        Interaction::Pairing {
            id: 7,
            name: "iPhone".into(),
            mac: "AA:BB".into(),
            passkey,
        }
    }

    fn phase(phase: UpdatePhase) -> Update {
        Update {
            phase,
            ..Update::default()
        }
    }

    #[test]
    fn the_code_is_shown_in_two_groups_with_leading_zeros() {
        let v = view(&Ask::Request(pairing(Some(4521))), &Strings::new("en"));
        assert_eq!(v.code, "004 521");
        assert_eq!(v.message, "iPhone wants to pair");
        assert!(!v.hint.is_empty());
    }

    #[test]
    fn a_request_without_a_code_shows_no_hint() {
        let v = view(&Ask::Request(pairing(None)), &Strings::new("en"));
        assert!(v.code.is_empty() && v.hint.is_empty());
    }

    #[test]
    fn declining_comes_first_and_names_the_request() {
        let v = view(&Ask::Request(pairing(None)), &Strings::new("en"));
        assert_eq!(
            v.choices[0].act,
            Act::Send(Action::AnswerPairing {
                id: 7,
                accept: false
            })
        );
        assert_eq!(
            v.choices[1].act,
            Act::Send(Action::AnswerPairing {
                id: 7,
                accept: true
            })
        );
    }

    #[test]
    fn a_restart_counts_down_with_declining_first() {
        let asked = |host| {
            let restart = Interaction::Restart { host, seconds: 10 };
            view(&Ask::Request(restart), &Strings::new("en"))
        };
        let v = asked(false);
        assert_eq!(v.close_in, Some(10));
        assert_eq!(
            v.choices[0].act,
            Act::Send(Action::AnswerRestart { accept: false })
        );
        assert_eq!(
            v.choices[1].act,
            Act::Send(Action::AnswerRestart { accept: true })
        );
        assert_eq!(v.choices[1].label, "Restart LIVI");
        assert_eq!(asked(true).choices[1].label, "Restart System");
    }

    #[test]
    fn a_download_shows_its_progress() {
        let u = Update {
            phase: UpdatePhase::Download,
            received: 1048576.0,
            total: 4194304.0,
            ..Update::default()
        };
        let v = view(&Ask::Update(u), &Strings::new("en"));
        assert_eq!(v.message, "Downloading");
        assert!((v.progress.unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(v.detail, "25% · 1.0 MB / 4.0 MB");
        assert_eq!(v.choices[0].act, Act::Send(Action::AbortUpdate));
        assert!(v.choices[0].enabled);
    }

    #[test]
    fn a_ready_update_can_be_installed() {
        let v = view(&Ask::Update(phase(UpdatePhase::Ready)), &Strings::new("en"));
        let acts: Vec<_> = v.choices.iter().map(|c| c.act.clone()).collect();
        assert_eq!(
            acts,
            [
                Act::Send(Action::AbortUpdate),
                Act::Send(Action::InstallUpdate)
            ]
        );
    }

    #[test]
    fn an_abort_is_no_error_and_closes_itself() {
        let u = Update {
            phase: UpdatePhase::Error,
            error: Some(UPDATE_ABORTED.into()),
            ..Update::default()
        };
        let v = view(&Ask::Update(u), &Strings::new("en"));
        assert_eq!(v.message, "Aborted by user");
        assert!(!v.alert && v.choices.is_empty() && v.progress.is_none());
        assert_eq!(v.close_in, Some(3));
    }

    #[test]
    fn a_confirmation_offers_no_first_and_closes_on_yes() {
        let mut asks = Asks::default();
        let action = Action::SetConfig {
            patch: serde_json::json!({ "eqEdit": "" }),
        };
        asks.confirm(Confirm {
            title: "Delete EQ".into(),
            message: "Really?".into(),
            yes: "Remove".into(),
            action: action.clone(),
            then_open: "audio/eq",
        });
        let idle = Update::default();
        let Some(ask) = asks.next(None, &idle) else {
            panic!("the confirmation shows");
        };
        let v = view(&ask, &Strings::new("en"));
        assert_eq!(v.choices[0].label, "No");
        assert_eq!(v.choices[0].act, Act::Dismiss);
        assert_eq!(v.choices[1].act, Act::Do(action, "audio/eq"));
        asks.dismiss();
        assert_eq!(asks.next(None, &idle), None);
    }

    #[test]
    fn walking_away_from_a_confirmation_cancels_only_it() {
        let mut asks = Asks::default();
        asks.confirm(Confirm {
            title: "Delete EQ".into(),
            message: "Really?".into(),
            yes: "Remove".into(),
            action: Action::Quit,
            then_open: "audio/eq",
        });
        assert!(asks.cancel());
        assert_eq!(asks.next(None, &Update::default()), None);
        assert!(!asks.cancel());
        let p = pairing(None);
        assert_eq!(
            asks.next(Some(&p), &Update::default()),
            Some(Ask::Request(p))
        );
    }

    #[test]
    fn pairing_goes_before_a_running_update() {
        let mut asks = Asks::default();
        let p = pairing(None);
        let ask = asks.next(Some(&p), &phase(UpdatePhase::Download));
        assert_eq!(ask, Some(Ask::Request(p)));
        assert!(matches!(
            asks.next(None, &phase(UpdatePhase::Download)),
            Some(Ask::Update(_))
        ));
    }

    #[test]
    fn an_old_error_is_not_shown() {
        let mut asks = Asks::default();
        assert_eq!(asks.next(None, &phase(UpdatePhase::Error)), None);
    }

    #[test]
    fn an_error_stays_until_closed() {
        let mut asks = Asks::default();
        asks.next(None, &phase(UpdatePhase::Download));
        assert!(asks.next(None, &phase(UpdatePhase::Error)).is_some());
        assert!(asks.next(None, &phase(UpdatePhase::Error)).is_some());
        asks.dismiss();
        assert_eq!(asks.next(None, &phase(UpdatePhase::Error)), None);
    }

    #[test]
    fn an_idle_update_asks_nothing() {
        let mut asks = Asks::default();
        assert_eq!(asks.next(None, &phase(UpdatePhase::Idle)), None);
    }
}

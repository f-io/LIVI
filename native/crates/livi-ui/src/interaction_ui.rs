// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use livi_core_client::Client;
use livi_core_proto::state::{Interaction, Update};
use livi_ui_model::interaction::{Act, Asks, Choice, view};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{AppWindow, Focus, FocusZone, InteractionChoice, InteractionState, Page};

struct Shown {
    key: String,
    choices: Vec<Choice>,
}

thread_local! {
    static ASKS: RefCell<Asks> = RefCell::new(Asks::default());
    static INPUT: RefCell<(Option<Interaction>, Update)> = RefCell::new(Default::default());
    static OPEN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    static RETURN_TO: Cell<Option<Page>> = const { Cell::new(None) };
    static COUNTDOWN: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

pub fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    let c = client.clone();
    ui.global::<InteractionState>().on_choose(move |i| {
        let Some(choice) = OPEN.with_borrow(|o| {
            o.as_ref()
                .and_then(|o| o.choices.get(i as usize).cloned())
                .filter(|c| c.enabled)
        }) else {
            return;
        };
        match choice.act {
            Act::Send(action) => c.act(action),
            Act::Dismiss => {
                ASKS.with_borrow_mut(Asks::dismiss);
                if let Some(ui) = weak.upgrade() {
                    refresh(&ui);
                }
            }
            Act::Do(action, then_open) => {
                c.act(action);
                ASKS.with_borrow_mut(Asks::dismiss);
                if let Some(ui) = weak.upgrade() {
                    refresh(&ui);
                    crate::settings_ui::open_path(&ui, &c, then_open);
                }
            }
        }
    });
}

pub fn confirm(ui: &AppWindow, ask: livi_ui_model::interaction::Confirm) {
    ASKS.with_borrow_mut(|a| a.confirm(ask));
    refresh(ui);
}

pub fn left() {
    if ASKS.with_borrow_mut(Asks::cancel) {
        OPEN.set(None);
        RETURN_TO.set(None);
    }
}

pub fn follow(ui: &AppWindow, interaction: Option<Interaction>, update: Update) {
    INPUT.set((interaction, update));
    refresh(ui);
}

fn refresh(ui: &AppWindow) {
    let ask = INPUT.with_borrow(|(i, u)| ASKS.with_borrow_mut(|a| a.next(i.as_ref(), u)));
    let Some(ask) = ask else {
        OPEN.set(None);
        COUNTDOWN.set(None);
        if ui.get_page() == Page::Interaction {
            let back = RETURN_TO.take();
            match back {
                Some(page) => crate::choose(ui, page),
                None => crate::open_landing(ui),
            }
            if back != Some(Page::Projection) {
                ui.global::<Focus>().set_zone(FocusZone::None);
            }
        }
        return;
    };
    let shown = crate::settings_ui::with_strings(|t| view(&ask, t));
    let key = ask.key();
    let fresh = OPEN.with_borrow(|o| o.as_ref().is_none_or(|o| o.key != key));
    let s = ui.global::<InteractionState>();
    s.set_title(shown.title.into());
    s.set_message(shown.message.into());
    s.set_code(shown.code.into());
    s.set_has_progress(shown.progress.is_some());
    s.set_progress(shown.progress.unwrap_or_default());
    match shown.close_in {
        Some(n) if fresh => s.set_detail(format!("({n})").into()),
        Some(_) => {}
        None => s.set_detail(shown.detail.into()),
    }
    s.set_hint(shown.hint.into());
    s.set_alert(shown.alert);
    let mut at = 0;
    let choices: Vec<InteractionChoice> = shown
        .choices
        .iter()
        .map(|c| InteractionChoice {
            label: c.label.clone().into(),
            outlined: c.outlined,
            enabled: c.enabled,
            focus_at: if c.enabled {
                at += 1;
                at - 1
            } else {
                -1
            },
        })
        .collect();
    s.set_choices(ModelRc::from(Rc::new(VecModel::from(choices))));
    OPEN.set(Some(Shown {
        key,
        choices: shown.choices,
    }));
    if fresh {
        COUNTDOWN.set(shown.close_in.map(|n| countdown(ui, n)));
        let page = ui.get_page();
        if page != Page::Interaction {
            show(ui, page);
        } else {
            focus(ui);
        }
    }
}

pub fn show(ui: &AppWindow, then: Page) {
    RETURN_TO.set(Some(then));
    crate::choose(ui, Page::Interaction);
    focus(ui);
}

fn focus(ui: &AppWindow) {
    let f = ui.global::<Focus>();
    f.set_editing(false);
    f.set_main_index(0);
    f.set_zone(FocusZone::Main);
}

pub fn targets(ui: &AppWindow) -> Vec<usize> {
    let choices = ui.global::<InteractionState>().get_choices();
    (0..choices.row_count())
        .filter(|&i| choices.row_data(i).is_some_and(|c| c.enabled))
        .collect()
}

pub fn open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn returns_to() -> Option<Page> {
    RETURN_TO.get()
}

pub fn return_to(page: Page) {
    RETURN_TO.set(Some(page));
}

fn countdown(ui: &AppWindow, from: u32) -> slint::Timer {
    let weak = ui.as_weak();
    let left = Cell::new(from);
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(1),
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let n = left.get().saturating_sub(1);
            left.set(n);
            ui.global::<InteractionState>()
                .set_detail(format!("({n})").into());
            if n == 0 {
                ASKS.with_borrow_mut(Asks::dismiss);
                let weak = ui.as_weak();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        refresh(&ui);
                    }
                });
            }
        },
    );
    timer
}

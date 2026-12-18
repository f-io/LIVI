// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::Duration;

use serde_json::Value;

const NAVIGATION: &[&str] = &[
    "left",
    "right",
    "up",
    "down",
    "back",
    "selectDown",
    "selectUp",
    "knobLeft",
    "knobRight",
    "knobUp",
    "knobDown",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    None,
    Nav,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focused {
    Plain,
    Slider,
    Wheel,
    Number,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context {
    pub zone: Zone,
    pub focused: Focused,
    pub editing: bool,
    pub projection: bool,
    pub streaming: bool,
    pub dashboard: bool,
    pub settings_depth: usize,
    pub first: bool,
    pub repeat: bool,
    pub keyboard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Ignore,
    ToCore(String),
    ToProjection,
    CycleSession,
    NavStep(i32),
    NavOpen { enter_main: bool },
    EnterMain,
    ToNav,
    MainStep(i32),
    RowStep(i32),
    Activate,
    StartEditing,
    StopEditing,
    Adjust(i32),
    SettingsBack,
    Pager(i32),
    KeyStep(i32, i32),
    KeyPress,
}

pub fn binding<'a>(config: &'a Value, name: &str) -> &'a str {
    config["bindings"][name].as_str().unwrap_or("")
}

pub fn bound_to(config: &Value, code: &str) -> Option<String> {
    config["bindings"]
        .as_object()?
        .iter()
        .find(|(_, v)| v.as_str() == Some(code))
        .map(|(k, _)| k.clone())
}

pub fn typed_name(typed: &str) -> Option<String> {
    let mut chars = typed.chars();
    let c = chars.next()?;
    if chars.next().is_none() {
        return (!c.is_control() && !c.is_whitespace()).then(|| c.to_lowercase().collect());
    }
    (typed != "Unidentified" && typed.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| typed.to_string())
}

pub fn always_back(code: &str) -> bool {
    matches!(code, "Escape" | "BrowserBack")
}

pub fn resolve(code: &str, typed: Option<&str>, config: &Value) -> String {
    typed
        .and_then(typed_name)
        .filter(|name| bound_to(config, name).is_some())
        .unwrap_or_else(|| code.to_string())
}

/// The code a named binding presses, for a key that arrives by name from core.
pub fn code_for(name: &str, config: &Value) -> Option<String> {
    let fallback = match name {
        "left" | "knobLeft" => "ArrowLeft",
        "right" | "knobRight" => "ArrowRight",
        "up" | "knobUp" => "ArrowUp",
        "down" | "knobDown" => "ArrowDown",
        "selectDown" => "Enter",
        "back" => "Escape",
        "cycleSession" => "KeyS",
        _ => "",
    };
    Some(or(binding(config, name), fallback))
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

pub fn binding_value(code: &str, typed: Option<&str>) -> String {
    typed
        .and_then(typed_name)
        .unwrap_or_else(|| code.to_string())
}

fn or<'a>(v: &'a str, fallback: &'a str) -> &'a str {
    if v.is_empty() { fallback } else { v }
}

pub fn released(code: &str, config: &Value) -> Option<String> {
    (bound_to(config, code).as_deref() == Some("voiceAssistant")).then(|| code.to_string())
}

pub fn decide(code: &str, ctx: Context, config: &Value) -> Outcome {
    let b = |name: &str| binding(config, name);
    let is = |name: &str, fallback: &str| code == or(b(name), fallback);
    let knob = |name: &str| !b(name).is_empty() && code == b(name);
    let left = is("left", "ArrowLeft") || knob("knobLeft");
    let right = is("right", "ArrowRight") || knob("knobRight");
    let up = is("up", "ArrowUp") || knob("knobUp");
    let down = is("down", "ArrowDown") || knob("knobDown");
    let back = (!b("back").is_empty() && code == b("back")) || always_back(code);
    let enter = code == "Enter" || code == "NumpadEnter";
    let select_down = !b("selectDown").is_empty() && code == b("selectDown");
    let text_entry = ctx.focused == Focused::Text && ctx.editing;
    let number_entry = ctx.focused == Focused::Number && ctx.editing && ctx.zone == Zone::Main;
    let in_nav = ctx.zone == Zone::Nav;
    let in_main = ctx.zone == Zone::Main;
    let form = matches!(
        ctx.focused,
        Focused::Slider | Focused::Wheel | Focused::Number | Focused::Text
    ) && in_main;

    if code == or(b("cycleSession"), "KeyS") && !ctx.repeat && !text_entry {
        return Outcome::CycleSession;
    }

    if ctx.dashboard && !in_nav && !form {
        if left {
            return if ctx.first && !ctx.repeat {
                Outcome::ToNav
            } else {
                Outcome::Pager(-1)
            };
        }
        if right {
            return Outcome::Pager(1);
        }
    }

    if matches!(ctx.focused, Focused::Number | Focused::Text)
        && in_main
        && !ctx.editing
        && code == "Backspace"
    {
        return Outcome::Pass;
    }

    let mapped = bound_to(config, code);
    let in_projection = ctx.projection && ctx.streaming && !in_nav;
    if let Some(name) = &mapped {
        let navigation = NAVIGATION.contains(&name.as_str());
        if !text_entry && !number_entry && (in_projection || !navigation) {
            if ctx.repeat && ONCE.contains(&name.as_str()) {
                return Outcome::Ignore;
            }
            if name == "home" && !ctx.projection {
                return Outcome::ToProjection;
            }
            return Outcome::ToCore(code.to_string());
        }
    }

    if ctx.keyboard && (text_entry || number_entry) {
        return if always_back(code) || (back && code != "Backspace") {
            Outcome::StopEditing
        } else if enter || select_down {
            Outcome::KeyPress
        } else if left || right {
            Outcome::KeyStep(if left { -1 } else { 1 }, 0)
        } else if up || down {
            Outcome::KeyStep(0, if up { -1 } else { 1 })
        } else {
            Outcome::Pass
        };
    }

    if text_entry {
        if always_back(code) || enter {
            return Outcome::StopEditing;
        }
        return Outcome::Pass;
    }

    if number_entry {
        if always_back(code) || enter {
            return Outcome::StopEditing;
        }
        if up || right {
            return Outcome::Adjust(1);
        }
        if down || left {
            return Outcome::Adjust(-1);
        }
        return Outcome::Pass;
    }

    if in_nav {
        if left || up {
            return Outcome::NavStep(-1);
        }
        if right || down {
            return Outcome::NavStep(1);
        }
        if select_down {
            return Outcome::NavOpen {
                enter_main: !ctx.projection,
            };
        }
        if enter {
            return Outcome::NavOpen { enter_main: false };
        }
    }

    if ctx.zone == Zone::None && (left || right || up || down || enter || select_down) {
        return if ctx.projection {
            Outcome::ToNav
        } else {
            Outcome::EnterMain
        };
    }

    if !in_nav && back {
        if ctx.editing {
            return if ctx.dashboard {
                Outcome::ToNav
            } else {
                Outcome::StopEditing
            };
        }
        if ctx.settings_depth > 0 {
            return Outcome::SettingsBack;
        }
        return Outcome::ToNav;
    }

    if in_main && (enter || select_down) {
        return match ctx.focused {
            Focused::Plain => Outcome::Activate,
            Focused::Slider | Focused::Wheel | Focused::Number | Focused::Text => {
                if ctx.editing {
                    Outcome::StopEditing
                } else {
                    Outcome::StartEditing
                }
            }
        };
    }

    if in_main && (left || up || right || down) {
        let delta = if left || up { -1 } else { 1 };
        return match ctx.focused {
            Focused::Slider if ctx.editing && (left || right) => Outcome::Adjust(delta),
            Focused::Wheel if ctx.editing => {
                Outcome::Adjust(if up || down { -delta } else { delta })
            }
            Focused::Number if ctx.editing => {
                if up || down {
                    Outcome::Adjust(-delta)
                } else {
                    Outcome::Ignore
                }
            }
            _ if delta < 0 && ctx.first && !ctx.repeat => {
                if ctx.settings_depth > 0 {
                    Outcome::SettingsBack
                } else {
                    Outcome::ToNav
                }
            }
            _ if up || down => Outcome::RowStep(delta),
            _ => Outcome::MainStep(delta),
        };
    }

    Outcome::Ignore
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorKey {
    Show,
    Leave,
    Pass,
}

pub fn steers(code: &str, config: &Value) -> bool {
    match bound_to(config, code) {
        Some(name) => name != "back" && NAVIGATION.contains(&name.as_str()),
        None => matches!(
            code,
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Enter" | "NumpadEnter"
        ),
    }
}

const ONCE: [&str; 3] = ["voiceAssistant", "navigateHome", "navigateDestination"];

const MEDIA_BINDINGS: [&str; 5] = ["playPause", "play", "pause", "next", "prev"];

pub fn mirror_key(code: &str, config: &Value, shown: bool) -> MirrorKey {
    let b = |name: &str| binding(config, name);
    let media = bound_to(config, code).is_some_and(|name| MEDIA_BINDINGS.contains(&name.as_str()));
    if media || code == or(b("cycleSession"), "KeyS") {
        return MirrorKey::Pass;
    }
    let leave = always_back(code) || (!b("back").is_empty() && code == b("back"));
    if shown && leave {
        MirrorKey::Leave
    } else {
        MirrorKey::Show
    }
}

pub const HELD_GAP: Duration = Duration::from_millis(600);

pub fn held_factor(held: Duration) -> f32 {
    if held >= Duration::from_secs(3) {
        100.0
    } else if held >= Duration::from_secs(1) {
        10.0
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config() -> Value {
        json!({ "bindings": {
            "up": "ArrowUp", "down": "ArrowDown", "left": "ArrowLeft", "right": "ArrowRight",
            "selectDown": "Enter", "back": "Backspace", "cycleSession": "KeyS",
            "playPause": "KeyP", "voiceAssistant": "KeyV", "home": "KeyH"
        } })
    }

    fn ctx(zone: Zone) -> Context {
        Context {
            zone,
            focused: Focused::Plain,
            editing: false,
            projection: false,
            streaming: false,
            dashboard: false,
            settings_depth: 0,
            first: false,
            repeat: false,
            keyboard: false,
        }
    }

    #[test]
    fn a_mirror_key_first_shows_the_overlay_then_leaves() {
        assert_eq!(mirror_key("Backspace", &config(), false), MirrorKey::Show);
        assert_eq!(mirror_key("Backspace", &config(), true), MirrorKey::Leave);
        assert_eq!(mirror_key("ArrowLeft", &config(), true), MirrorKey::Show);
        assert_eq!(mirror_key("KeyS", &config(), true), MirrorKey::Pass);
    }

    #[test]
    fn arrows_knob_and_enter_steer_unless_bound_to_something_else() {
        let config = json!({ "bindings": {
            "knobLeft": "KeyQ", "back": "Backspace", "playPause": "KeyP", "next": "ArrowRight"
        } });
        for code in ["ArrowLeft", "ArrowUp", "Enter", "NumpadEnter", "KeyQ"] {
            assert!(steers(code, &config), "{code}");
        }
        for code in ["ArrowRight", "Backspace", "KeyP", "KeyX"] {
            assert!(!steers(code, &config), "{code}");
        }
    }

    #[test]
    fn media_keys_reach_the_phone_while_mirroring() {
        assert_eq!(mirror_key("KeyP", &config(), false), MirrorKey::Pass);
        assert_eq!(mirror_key("KeyP", &config(), true), MirrorKey::Pass);
    }

    #[test]
    fn media_bindings_go_to_core_everywhere() {
        assert_eq!(
            decide("KeyP", ctx(Zone::Main), &config()),
            Outcome::ToCore("KeyP".into())
        );
        assert_eq!(
            decide("KeyV", ctx(Zone::Nav), &config()),
            Outcome::ToCore("KeyV".into())
        );
    }

    #[test]
    fn home_in_a_livi_page_opens_the_projection() {
        let mut c = ctx(Zone::Main);
        assert_eq!(decide("KeyH", c, &config()), Outcome::ToProjection);
        c.projection = true;
        assert_eq!(decide("KeyH", c, &config()), Outcome::ToCore("KeyH".into()));
    }

    #[test]
    fn arrows_go_to_the_phone_only_on_the_projection() {
        let mut c = ctx(Zone::Main);
        assert_eq!(decide("ArrowDown", c, &config()), Outcome::RowStep(1));
        c.projection = true;
        c.streaming = true;
        assert_eq!(
            decide("ArrowDown", c, &config()),
            Outcome::ToCore("ArrowDown".into())
        );
    }

    #[test]
    fn nav_moves_and_opens() {
        assert_eq!(
            decide("ArrowRight", ctx(Zone::Nav), &config()),
            Outcome::NavStep(1)
        );
        assert_eq!(
            decide("ArrowUp", ctx(Zone::Nav), &config()),
            Outcome::NavStep(-1)
        );
        assert_eq!(
            decide("Enter", ctx(Zone::Nav), &config()),
            Outcome::NavOpen { enter_main: true }
        );
    }

    #[test]
    fn the_knob_moves_like_the_arrows() {
        let mut config = config();
        config["bindings"]["knobLeft"] = json!("KeyQ");
        config["bindings"]["knobRight"] = json!("KeyE");
        config["bindings"]["knobDown"] = json!("KeyX");
        assert_eq!(
            decide("KeyQ", ctx(Zone::Nav), &config),
            Outcome::NavStep(-1)
        );
        assert_eq!(
            decide("KeyE", ctx(Zone::Main), &config),
            Outcome::MainStep(1)
        );
        assert_eq!(decide("KeyX", ctx(Zone::None), &config), Outcome::EnterMain);
        let mut c = ctx(Zone::Main);
        c.projection = true;
        c.streaming = true;
        assert_eq!(decide("KeyE", c, &config), Outcome::ToCore("KeyE".into()));
    }

    #[test]
    fn the_back_key_always_goes_back() {
        let mut c = ctx(Zone::Main);
        c.settings_depth = 2;
        assert_eq!(decide("BrowserBack", c, &config()), Outcome::SettingsBack);
        c.settings_depth = 0;
        assert_eq!(decide("BrowserBack", c, &config()), Outcome::ToNav);
    }

    #[test]
    fn back_walks_up_then_to_the_nav() {
        let mut c = ctx(Zone::Main);
        c.settings_depth = 2;
        assert_eq!(decide("Escape", c, &config()), Outcome::SettingsBack);
        c.settings_depth = 0;
        assert_eq!(decide("Backspace", c, &config()), Outcome::ToNav);
    }

    #[test]
    fn stepping_back_past_the_first_element_leaves_level_by_level() {
        let mut c = ctx(Zone::Main);
        c.first = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::ToNav);
        assert_eq!(decide("ArrowUp", c, &config()), Outcome::ToNav);
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::MainStep(1));
        c.settings_depth = 2;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::SettingsBack);
        c.repeat = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::MainStep(-1));
        c.repeat = false;
        c.focused = Focused::Slider;
        c.editing = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::Adjust(-1));
    }

    #[test]
    fn the_first_dashboard_steps_back_to_the_nav() {
        let mut c = ctx(Zone::Main);
        c.dashboard = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::Pager(-1));
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::Pager(1));
        c.first = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::ToNav);
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::Pager(1));
    }

    #[test]
    fn wheels_turn_only_while_editing() {
        let mut c = ctx(Zone::Main);
        c.focused = Focused::Wheel;
        assert_eq!(decide("ArrowDown", c, &config()), Outcome::RowStep(1));
        assert_eq!(decide("Enter", c, &config()), Outcome::StartEditing);
        c.editing = true;
        assert_eq!(decide("ArrowUp", c, &config()), Outcome::Adjust(1));
        assert_eq!(decide("ArrowDown", c, &config()), Outcome::Adjust(-1));
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::Adjust(1));
        assert_eq!(decide("Enter", c, &config()), Outcome::StopEditing);
        assert_eq!(decide("Backspace", c, &config()), Outcome::StopEditing);
    }

    #[test]
    fn sliders_adjust_only_after_enter() {
        let mut c = ctx(Zone::Main);
        c.focused = Focused::Slider;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::MainStep(-1));
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::MainStep(1));
        assert_eq!(decide("Backspace", c, &config()), Outcome::ToNav);
        assert_eq!(decide("Enter", c, &config()), Outcome::StartEditing);
        c.editing = true;
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::Adjust(-1));
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::Adjust(1));
        assert_eq!(decide("Enter", c, &config()), Outcome::StopEditing);
        assert_eq!(decide("Backspace", c, &config()), Outcome::StopEditing);
    }

    #[test]
    fn holding_speeds_up_in_steps() {
        assert_eq!(held_factor(Duration::from_millis(200)), 1.0);
        assert_eq!(held_factor(Duration::from_millis(1500)), 10.0);
        assert_eq!(held_factor(Duration::from_secs(4)), 100.0);
    }

    #[test]
    fn numbers_edit_with_enter() {
        let mut c = ctx(Zone::Main);
        c.focused = Focused::Number;
        assert_eq!(decide("Enter", c, &config()), Outcome::StartEditing);
        c.editing = true;
        assert_eq!(decide("ArrowUp", c, &config()), Outcome::Adjust(1));
        assert_eq!(decide("ArrowDown", c, &config()), Outcome::Adjust(-1));
        assert_eq!(decide("Digit7", c, &config()), Outcome::Pass);
        assert_eq!(decide("Backspace", c, &config()), Outcome::Pass);
        assert_eq!(decide("ArrowLeft", c, &config()), Outcome::Adjust(-1));
        assert_eq!(decide("ArrowRight", c, &config()), Outcome::Adjust(1));
        assert_eq!(decide("Enter", c, &config()), Outcome::StopEditing);
    }

    #[test]
    fn text_entry_keeps_its_keys() {
        let mut c = ctx(Zone::Main);
        c.focused = Focused::Text;
        c.editing = true;
        assert_eq!(decide("KeyP", c, &config()), Outcome::Pass);
        assert_eq!(decide("KeyS", c, &config()), Outcome::Pass);
        assert_eq!(decide("Backspace", c, &config()), Outcome::Pass);
        assert_eq!(decide("Escape", c, &config()), Outcome::StopEditing);
    }

    #[test]
    fn the_on_screen_keyboard_takes_the_arrows_and_enter() {
        for focused in [Focused::Text, Focused::Number] {
            let mut c = ctx(Zone::Main);
            c.focused = focused;
            c.editing = true;
            c.keyboard = true;
            assert_eq!(decide("ArrowUp", c, &config()), Outcome::KeyStep(0, -1));
            assert_eq!(decide("ArrowRight", c, &config()), Outcome::KeyStep(1, 0));
            assert_eq!(decide("Enter", c, &config()), Outcome::KeyPress);
            assert_eq!(decide("Backspace", c, &config()), Outcome::Pass);
            assert_eq!(decide("KeyA", c, &config()), Outcome::Pass);
            assert_eq!(decide("Escape", c, &config()), Outcome::StopEditing);
        }
    }

    #[test]
    fn nothing_focused_enters_the_page() {
        assert_eq!(
            decide("ArrowDown", ctx(Zone::None), &config()),
            Outcome::EnterMain
        );
        assert_eq!(
            decide("KeyS", ctx(Zone::None), &config()),
            Outcome::CycleSession
        );
    }

    #[test]
    fn push_to_talk_releases() {
        assert_eq!(released("KeyV", &config()), Some("KeyV".into()));
        assert_eq!(released("KeyP", &config()), None);
    }

    #[test]
    fn a_key_goes_by_what_it_types_when_a_binding_names_that() {
        let config = json!({ "bindings": { "zoomIn": "+", "home": "h", "back": "KeyB" } });
        assert_eq!(resolve("BracketRight", Some("+"), &config), "+");
        assert_eq!(resolve("Equal", Some("+"), &config), "+");
        assert_eq!(resolve("KeyH", Some("H"), &config), "h");
        assert_eq!(resolve("KeyB", Some("b"), &config), "KeyB");
        assert_eq!(resolve("Space", Some(" "), &config), "Space");
        assert_eq!(resolve("ArrowUp", Some("ArrowUp"), &config), "ArrowUp");
        assert_eq!(binding_value("BracketRight", Some("+")), "+");
        assert_eq!(binding_value("KeyZ", Some("Y")), "y");
        assert_eq!(binding_value("F5", Some("F5")), "F5");
        assert_eq!(binding_value("Space", Some(" ")), "Space");
        assert_eq!(binding_value("Fn", None), "Fn");
    }

    #[test]
    fn a_named_key_presses_its_binding_or_the_usual_key() {
        assert_eq!(code_for("back", &config()).as_deref(), Some("Backspace"));
        assert_eq!(
            code_for("knobDown", &config()).as_deref(),
            Some("ArrowDown")
        );
        assert_eq!(code_for("zoomIn", &config()), None);
    }
}

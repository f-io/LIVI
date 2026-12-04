// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::time::{Local, local, unix_ms};
use livi_core_proto::message::Action;

use crate::settings::node::ClockPart;

const FIRST_YEAR: i32 = 2020;
const LAST_YEAR: i32 = 2060;

#[derive(Debug, Clone, PartialEq)]
pub struct Wheel {
    pub items: Vec<String>,
    pub at: usize,
}

pub fn now() -> Local {
    local((unix_ms() / 1000.0) as i64)
}

pub fn shown(part: ClockPart, at: Local) -> String {
    match part {
        ClockPart::Date => format!("{:02}.{:02}.{}", at.day, at.month, at.year),
        ClockPart::Time => format!("{:02}:{:02}:{:02}", at.hour, at.minute, at.second),
    }
}

fn wheel(from: i32, to: i32, at: i32, width: usize) -> Wheel {
    Wheel {
        items: (from..=to).map(|v| format!("{v:0width$}")).collect(),
        at: (at.clamp(from, to) - from) as usize,
    }
}

pub fn wheels(part: ClockPart, at: Local) -> Vec<Wheel> {
    match part {
        ClockPart::Date => vec![
            wheel(1, 31, at.day, 2),
            wheel(1, 12, at.month, 2),
            wheel(FIRST_YEAR, LAST_YEAR, at.year, 4),
        ],
        ClockPart::Time => vec![
            wheel(0, 23, at.hour, 2),
            wheel(0, 59, at.minute, 2),
            wheel(0, 59, at.second, 2),
        ],
    }
}

pub fn action(part: ClockPart, at: &[usize]) -> Option<Action> {
    let v = |i: usize| at.get(i).map(|&n| n as i32);
    Some(match part {
        ClockPart::Date => Action::SetDate {
            day: v(0)? + 1,
            month: v(1)? + 1,
            year: v(2)? + FIRST_YEAR,
        },
        ClockPart::Time => Action::SetTime {
            hour: v(0)?,
            minute: v(1)?,
            second: v(2)?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Local = Local {
        year: 2026,
        month: 12,
        day: 4,
        hour: 9,
        minute: 5,
        second: 0,
    };

    #[test]
    fn the_wheels_start_at_the_shown_date_and_time() {
        assert_eq!(shown(ClockPart::Date, AT), "04.12.2026");
        assert_eq!(shown(ClockPart::Time, AT), "09:05:00");
        let date = wheels(ClockPart::Date, AT);
        let picked: Vec<_> = date.iter().map(|w| w.items[w.at].as_str()).collect();
        assert_eq!(picked, ["04", "12", "2026"]);
        let at: Vec<_> = date.iter().map(|w| w.at).collect();
        assert_eq!(
            action(ClockPart::Date, &at),
            Some(Action::SetDate {
                year: 2026,
                month: 12,
                day: 4
            })
        );
    }

    #[test]
    fn the_picked_time_goes_to_the_core() {
        let time = wheels(ClockPart::Time, AT);
        assert_eq!(time[1].items.len(), 60);
        assert_eq!(
            action(ClockPart::Time, &[23, 59, 30]),
            Some(Action::SetTime {
                hour: 23,
                minute: 59,
                second: 30
            })
        );
        assert_eq!(action(ClockPart::Time, &[1, 2]), None);
    }
}

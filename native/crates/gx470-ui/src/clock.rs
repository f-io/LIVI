// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Mutex;

static OFFSET: Mutex<Option<i32>> = Mutex::new(None);

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn set_offset(minutes: Option<i32>) {
    *OFFSET.lock().unwrap_or_else(|e| e.into_inner()) = minutes;
}

fn tm_shifted(offset_secs: i64) -> libc::tm {
    // SAFETY: time accepts a null output pointer.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let extra = *OFFSET.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: an all-zero tm is valid; gmtime_r and localtime_r only write into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    match extra {
        Some(minutes) => {
            let shifted = now.wrapping_add(i64::from(minutes) * 60 + offset_secs);
            // SAFETY: shifted and tm are valid pointers for gmtime_r.
            unsafe {
                libc::gmtime_r(&shifted, &mut tm);
            }
        }
        None => {
            let shifted = now.wrapping_add(offset_secs);
            // SAFETY: shifted and tm are valid pointers for localtime_r.
            unsafe {
                libc::localtime_r(&shifted, &mut tm);
            }
        }
    }
    tm
}

pub fn now_text() -> String {
    let tm = tm_shifted(0);
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

pub fn arrival_text(eta_minutes: u32) -> String {
    let tm = tm_shifted(i64::from(eta_minutes) * 60);
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

pub fn date_text() -> String {
    let tm = tm_shifted(0);
    let wday = DAYS.get(tm.tm_wday as usize).copied().unwrap_or("Day");
    let mon = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("Mon");
    format!("{wday}, {mon} {}", tm.tm_mday)
}

pub fn stamp() -> String {
    let mut tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    // SAFETY: tv is a valid timeval, the timezone argument may be null.
    unsafe { libc::gettimeofday(&mut tv, std::ptr::null_mut()) };
    let now = tv.tv_sec;
    // SAFETY: an all-zero tm is valid; localtime_r only writes into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        tv.tv_usec / 1000
    )
}

// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Mutex;

static OFFSET: Mutex<Option<i32>> = Mutex::new(None);

pub fn set_offset(minutes: Option<i32>) {
    *OFFSET.lock().unwrap_or_else(|e| e.into_inner()) = minutes;
}

fn now() -> (i32, i32, bool) {
    // SAFETY: time accepts a null output pointer.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let offset = *OFFSET.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: an all-zero tm is valid, localtime_r and gmtime_r only write into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    match offset {
        // SAFETY: both pointers are valid for the call.
        Some(minutes) => unsafe {
            libc::gmtime_r(&now.wrapping_add((minutes * 60).into()), &mut tm);
        },
        // SAFETY: both pointers are valid for the call.
        None => unsafe {
            libc::localtime_r(&now, &mut tm);
        },
    }
    (tm.tm_hour, tm.tm_min, tm.tm_sec % 2 == 0)
}

pub fn now_text() -> String {
    let (h, m, colon) = now();
    let sep = if colon { ':' } else { ' ' };
    format!("{h:02}{sep}{m:02}")
}

pub fn show(d: &crate::DashState<'_>) {
    let (h, m, colon) = now();
    d.set_clock_h(format!("{h:02}").into());
    d.set_clock_m(format!("{m:02}").into());
    d.set_colon(colon);
}

pub fn stamp() -> String {
    let mut tv: libc::timeval = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    // SAFETY: tv is a valid timeval, the timezone argument may be null.
    unsafe { libc::gettimeofday(&mut tv, std::ptr::null_mut()) };
    let now = tv.tv_sec;
    // SAFETY: an all-zero tm is valid, localtime_r only writes into it.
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

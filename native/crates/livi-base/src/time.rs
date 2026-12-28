// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[cfg(not(target_os = "ios"))]
pub fn set_clock(secs: i64) -> std::io::Result<()> {
    let at = libc::timespec {
        tv_sec: secs as _,
        tv_nsec: 0,
    };
    // SAFETY: at is a valid timespec for the call.
    if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &at) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let _ = std::process::Command::new(crate::sys::tool("fake-hwclock"))
        .arg("save")
        .output();
    Ok(())
}

#[cfg(target_os = "ios")]
pub fn set_clock(_secs: i64) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(target_os = "linux")]
fn confirmed_file() -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}{}", crate::run::CLOCK_CONFIRMED, boot.trim()))
}

#[cfg(target_os = "linux")]
pub fn confirm_clock() {
    if let Some(file) = confirmed_file() {
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(file);
    }
}

#[cfg(target_os = "linux")]
pub fn clock_confirmed() -> bool {
    // SAFETY: an all-zero timex is valid and only reads the clock state.
    let mut at: libc::timex = unsafe { std::mem::zeroed() };
    // SAFETY: at is a valid timex for the call.
    let ntp = unsafe { libc::adjtimex(&mut at) } >= 0 && at.status & libc::STA_UNSYNC == 0;
    ntp || confirmed_file().is_some_and(|file| std::path::Path::new(&file).exists())
}

#[cfg(not(target_os = "linux"))]
pub fn confirm_clock() {}

#[cfg(not(target_os = "linux"))]
pub fn clock_confirmed() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

pub fn local(secs: i64) -> Local {
    // SAFETY: an all-zero tm is valid, localtime_r only writes into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    unsafe { libc::localtime_r(&(secs as _), &mut tm) };
    Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon + 1,
        day: tm.tm_mday,
        hour: tm.tm_hour,
        minute: tm.tm_min,
        second: tm.tm_sec,
    }
}

pub fn from_local(at: Local) -> Option<i64> {
    // SAFETY: an all-zero tm is valid, every field mktime reads is set below.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = at.year - 1900;
    tm.tm_mon = at.month - 1;
    tm.tm_mday = at.day;
    tm.tm_hour = at.hour;
    tm.tm_min = at.minute;
    tm.tm_sec = at.second;
    tm.tm_isdst = -1;
    // SAFETY: tm is a valid, initialised tm.
    let secs = unsafe { libc::mktime(&mut tm) };
    (secs != -1).then_some(secs as i64)
}

pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_time_goes_back_to_the_same_second() {
        let now = 1_764_838_800;
        assert_eq!(from_local(local(now)), Some(now));
        let mut later = local(now);
        later.minute += 61;
        assert_eq!(from_local(later), Some(now + 61 * 60));
    }

    #[test]
    fn days_and_dates_map_both_ways() {
        for (days, date) in [
            (0, (1970, 1, 1)),
            (-1, (1969, 12, 31)),
            (11_016, (2000, 2, 29)),
            (20_366, (2025, 10, 5)),
            (-719_468, (0, 3, 1)),
        ] {
            assert_eq!(civil_from_days(days), date);
            assert_eq!(
                days_from_civil(date.0, i64::from(date.1), i64::from(date.2)),
                days
            );
        }
    }

    #[test]
    fn every_day_of_four_centuries_round_trips() {
        for days in -146_097..146_097 {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
        }
    }
}

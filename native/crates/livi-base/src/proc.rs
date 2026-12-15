// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct CpuSample {
    at: Instant,
    times: (u64, u64),
    shown: String,
}

pub fn cpu() -> String {
    const MIN_SPAN: Duration = Duration::from_secs(1);
    static LAST: Mutex<Option<CpuSample>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = last.as_ref()
        && s.at.elapsed() < MIN_SPAN
    {
        return s.shown.clone();
    }
    let Some(now) = fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| cpu_times(&s))
    else {
        return String::new();
    };
    let shown = last
        .as_ref()
        .and_then(|s| busy_percent(s.times, now))
        .map_or(String::new(), |p| format!("{p} %"));
    *last = Some(CpuSample {
        at: Instant::now(),
        times: now,
        shown: shown.clone(),
    });
    shown
}

/// Busy and total jiffies of all CPUs from /proc/stat, idle and iowait are the idle part.
fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let fields: Vec<u64> = stat
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace()
        .take(8)
        .map_while(|f| f.parse().ok())
        .collect();
    let total: u64 = fields.iter().sum();
    let idle = fields.get(3)? + fields.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

fn busy_percent((busy0, total0): (u64, u64), (busy1, total1): (u64, u64)) -> Option<u64> {
    let total = total1.checked_sub(total0).filter(|&t| t > 0)?;
    let busy = busy1.saturating_sub(busy0).min(total);
    Some((busy * 100 + total / 2) / total)
}

pub fn read_trim(path: &str) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn uptime_text(s: &str) -> String {
    let secs = s
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

#[cfg(not(target_os = "android"))]
pub fn kernel() -> String {
    read_trim("/proc/sys/kernel/osrelease")
}

#[cfg(target_os = "android")]
pub fn kernel() -> String {
    rustix::system::uname()
        .release()
        .to_string_lossy()
        .into_owned()
}

#[cfg(not(target_os = "android"))]
pub fn uptime() -> String {
    uptime_text(&read_trim("/proc/uptime"))
}

#[cfg(target_os = "android")]
pub fn uptime() -> String {
    uptime_text(&rustix::system::sysinfo().uptime.to_string())
}

#[cfg(target_os = "android")]
pub fn load() -> String {
    const ONE: f64 = 65536.0;
    rustix::system::sysinfo()
        .loads
        .map(|l| format!("{:.2}", l as f64 / ONE))
        .join(" · ")
}

#[cfg(not(target_os = "android"))]
pub fn load() -> String {
    read_trim("/proc/loadavg")
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn memory() -> String {
    let (total_kb, avail_kb) = meminfo_kb();
    mem_text(total_kb, avail_kb)
}

pub fn meminfo_kb() -> (u64, u64) {
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    if let Ok(s) = fs::read_to_string("/proc/meminfo") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
    }
    (total_kb, avail_kb)
}

fn mem_text(total_kb: u64, avail_kb: u64) -> String {
    let mb = |kb: u64| (kb + 512) / 1024;
    format!(
        "{} MB used / {} MB total",
        mb(total_kb.saturating_sub(avail_kb)),
        mb(total_kb)
    )
}

#[cfg(test)]
mod tests {
    use super::{busy_percent, cpu_times, mem_text};

    #[test]
    fn the_cpu_share_comes_from_two_samples_of_proc_stat() {
        let a =
            cpu_times("cpu  969 0 4050 63337 24 0 54 0 0 0\ncpu0 969 0 4050 63337 24 0 54 0 0 0\n");
        let b = cpu_times("cpu  998 0 4147 65214 24 0 55 0 0 0\n");
        assert_eq!(a, Some((5073, 68434)));
        assert_eq!(busy_percent(a.unwrap(), b.unwrap()), Some(6));
        assert_eq!(busy_percent(a.unwrap(), a.unwrap()), None, "no time passed");
        assert_eq!(cpu_times("intr 1 2 3"), None);
    }

    #[test]
    fn memory_reads_in_whole_megabytes() {
        assert_eq!(mem_text(123_940, 112_276), "11 MB used / 121 MB total");
    }
}

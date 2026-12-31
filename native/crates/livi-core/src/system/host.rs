// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_media::compositor::Panel;

pub fn car_name(hostname: &str, max: usize) -> Option<String> {
    let name = hostname.split('.').next().unwrap_or("").trim();
    if name.is_empty() || name.eq_ignore_ascii_case("localhost") {
        return None;
    }
    Some(name.chars().take(max).collect())
}

pub fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buf is writable for buf.len() bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

fn plausible_mm(panel: &Panel) -> bool {
    let px = f64::from(panel.width_px) / f64::from(panel.height_px.max(1));
    let mm = f64::from(panel.width_mm) / f64::from(panel.height_mm.max(1));
    panel.width_mm >= 30 && panel.height_mm >= 30 && (mm / px - 1.0).abs() <= 0.1
}

fn without_implausible_mm(panel: Panel) -> Panel {
    if plausible_mm(&panel) {
        return panel;
    }
    println!(
        "[core] ignoring the reported screen size: {}x{} mm over {}x{} px",
        panel.width_mm, panel.height_mm, panel.width_px, panel.height_px
    );
    Panel {
        width_mm: 0,
        height_mm: 0,
        ..panel
    }
}

#[cfg(any(target_os = "linux", test))]
fn edid_panel(edid: &[u8]) -> Option<Panel> {
    if edid.len() < 128 {
        return None;
    }
    let dtd = &edid[0x36..0x48];
    if dtd[0] == 0 && dtd[1] == 0 {
        return None;
    }
    let b = |i: usize| u32::from(dtd[i]);
    let width_mm = ((b(14) & 0xf0) << 4) | b(12);
    let height_mm = ((b(14) & 0x0f) << 8) | b(13);
    let width = ((b(4) & 0xf0) << 4) | b(2);
    let height = ((b(7) & 0xf0) << 4) | b(5);
    (width_mm > 0 && height_mm > 0 && width > 0 && height > 0).then(|| {
        without_implausible_mm(Panel {
            width_mm,
            height_mm,
            width_px: width,
            height_px: height,
        })
    })
}

#[cfg(any(target_os = "linux", test))]
fn forced_edid_connector(cmdline: &str) -> Option<&str> {
    let value = cmdline
        .split_whitespace()
        .find_map(|t| t.strip_prefix("drm.edid_firmware="))?;
    let (connector, _) = value.split_once(':')?;
    let valid = !connector.is_empty()
        && connector
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    valid.then_some(connector)
}

#[cfg(target_os = "linux")]
pub fn panel_native() -> Option<Panel> {
    use std::fs;

    let cmdline = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let connected: Vec<String> = fs::read_dir("/sys/class/drm")
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| is_connector(n))
        .filter(|n| {
            fs::read_to_string(format!("/sys/class/drm/{n}/status"))
                .is_ok_and(|s| s.trim() == "connected")
        })
        .collect();
    let pick = match forced_edid_connector(&cmdline) {
        Some(forced) => connected
            .iter()
            .find(|n| n.ends_with(&format!("-{forced}")))?,
        None if connected.len() == 1 => &connected[0],
        None => return None,
    };
    let panel = fs::read(format!("/sys/class/drm/{pick}/edid"))
        .ok()
        .and_then(|edid| edid_panel(&edid))
        .or_else(|| {
            let (width_px, height_px) =
                mode_px(&fs::read_to_string(format!("/sys/class/drm/{pick}/modes")).ok()?)?;
            Some(Panel {
                width_mm: 0,
                height_mm: 0,
                width_px,
                height_px,
            })
        })?;
    println!(
        "[core] {pick}: {}x{} px, {}x{} mm",
        panel.width_px, panel.height_px, panel.width_mm, panel.height_mm
    );
    Some(panel)
}

#[cfg(any(target_os = "linux", test))]
fn mode_px(modes: &str) -> Option<(u32, u32)> {
    let (w, h) = modes.lines().next()?.split_once('x')?;
    let h = h.trim_end_matches(|c: char| !c.is_ascii_digit());
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(not(any(target_os = "linux", in_process)))]
pub fn panel_native() -> Option<Panel> {
    None
}

#[cfg(in_process)]
static SCREEN: std::sync::OnceLock<Panel> = std::sync::OnceLock::new();

#[cfg(in_process)]
pub fn set_screen(width_mm: f64, height_mm: f64, width_px: usize, height_px: usize) {
    let Some(panel) = screen_panel_from(width_mm, height_mm, width_px, height_px) else {
        println!("[core] the display reported no usable size");
        return;
    };
    println!(
        "[core] screen: {}x{} mm over {}x{} px",
        panel.width_mm, panel.height_mm, panel.width_px, panel.height_px
    );
    let _ = SCREEN.set(panel);
}

#[cfg(in_process)]
pub fn panel_native() -> Option<Panel> {
    SCREEN.get().copied()
}

#[cfg(in_process)]
pub fn screen_panel() -> Option<Panel> {
    SCREEN.get().copied()
}

#[cfg(target_os = "macos")]
pub fn screen_panel() -> Option<Panel> {
    use std::ffi::c_void;

    #[repr(C)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayScreenSize(display: u32) -> CGSize;
        fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
        fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: *mut c_void) -> usize;
        fn CGDisplayModeRelease(mode: *mut c_void);
    }

    // SAFETY: plain CoreGraphics queries. The copied mode is checked for null and released once.
    let (mm, px) = unsafe {
        let display = CGMainDisplayID();
        let mm = CGDisplayScreenSize(display);
        let mode = CGDisplayCopyDisplayMode(display);
        if mode.is_null() {
            return None;
        }
        let px = (
            CGDisplayModeGetPixelWidth(mode),
            CGDisplayModeGetPixelHeight(mode),
        );
        CGDisplayModeRelease(mode);
        (mm, px)
    };
    let panel = screen_panel_from(mm.width, mm.height, px.0, px.1)?;
    println!(
        "[core] screen: {}x{} mm over {}x{} px",
        panel.width_mm, panel.height_mm, panel.width_px, panel.height_px
    );
    Some(panel)
}

#[cfg(not(any(target_os = "macos", in_process)))]
pub fn screen_panel() -> Option<Panel> {
    None
}

#[cfg(any(target_os = "macos", in_process, test))]
fn screen_panel_from(
    width_mm: f64,
    height_mm: f64,
    width_px: usize,
    height_px: usize,
) -> Option<Panel> {
    let panel = Panel {
        width_mm: width_mm.round() as u32,
        height_mm: height_mm.round() as u32,
        width_px: u32::try_from(width_px).ok()?,
        height_px: u32::try_from(height_px).ok()?,
    };
    let known = panel.width_mm > 0 && panel.height_mm > 0 && panel.width_px > 0;
    (known && panel.height_px > 0).then(|| without_implausible_mm(panel))
}

#[cfg(any(target_os = "linux", test))]
fn is_connector(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("card") else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_needs_both_sizes() {
        let panel = screen_panel_from(286.4, 178.9, 2560, 1600).unwrap();
        assert_eq!((panel.width_mm, panel.height_mm), (286, 179));
        assert_eq!((panel.width_px, panel.height_px), (2560, 1600));
        assert_eq!(screen_panel_from(0.0, 178.9, 2560, 1600), None);
        assert_eq!(screen_panel_from(286.4, 178.9, 2560, 0), None);
    }

    #[test]
    fn a_size_that_does_not_match_the_pixels_is_unknown() {
        let panel = screen_panel_from(184.9, 33.2, 1280, 720).unwrap();
        assert_eq!((panel.width_mm, panel.height_mm), (0, 0));
        assert_eq!((panel.width_px, panel.height_px), (1280, 720));
        for (width, height, width_mm, height_mm) in [
            (1920, 1080, 16, 9),
            (1920, 1080, 300, 300),
            (1024, 768, 160, 90),
        ] {
            let panel = edid_panel(&edid(width, height, width_mm, height_mm)).unwrap();
            assert_eq!((panel.width_mm, panel.height_mm), (0, 0));
            assert_eq!((panel.width_px, panel.height_px), (width, height));
        }
    }

    #[test]
    fn the_screen_is_read_or_left_alone() {
        if let Some(panel) = screen_panel() {
            assert!(panel.width_px > 0 && panel.height_px > 0);
        }
    }

    #[test]
    fn car_name_from_the_host() {
        assert_eq!(car_name("golf.fritz.box", 20).as_deref(), Some("golf"));
        assert_eq!(car_name("  ", 20), None);
        assert_eq!(car_name("LocalHost.lan", 20), None);
        assert_eq!(
            car_name("a-very-long-host-name-indeed", 20).as_deref(),
            Some("a-very-long-host-nam")
        );
    }

    fn edid(width: u32, height: u32, width_mm: u32, height_mm: u32) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        let d = 0x36;
        e[d] = 0x01;
        e[d + 2] = (width & 0xff) as u8;
        e[d + 4] = ((width >> 4) & 0xf0) as u8;
        e[d + 5] = (height & 0xff) as u8;
        e[d + 7] = ((height >> 4) & 0xf0) as u8;
        e[d + 12] = (width_mm & 0xff) as u8;
        e[d + 13] = (height_mm & 0xff) as u8;
        e[d + 14] = (((width_mm >> 4) & 0xf0) | ((height_mm >> 8) & 0x0f)) as u8;
        e
    }

    #[test]
    fn edid_gives_the_native_mode_and_size() {
        assert_eq!(
            edid_panel(&edid(1920, 1080, 344, 194)),
            Some(Panel {
                width_mm: 344,
                height_mm: 194,
                width_px: 1920,
                height_px: 1080
            })
        );
        assert_eq!(edid_panel(&edid(1024, 600, 0, 0)), None);
        assert_eq!(edid_panel(&edid(1920, 1080, 344, 194)[..127]), None);
        let mut no_timing = edid(1920, 1080, 344, 194);
        no_timing[0x36] = 0;
        assert_eq!(edid_panel(&no_timing), None);
    }

    #[test]
    fn a_panel_without_edid_reads_its_first_mode() {
        assert_eq!(mode_px("452x1280\n"), Some((452, 1280)));
        assert_eq!(mode_px("1920x1080i\n1280x720\n"), Some((1920, 1080)));
        assert_eq!(mode_px(""), None);
    }

    #[test]
    fn forced_connector_from_the_command_line() {
        let line = "console=tty1 drm.edid_firmware=HDMI-A-1:edid/panel.bin quiet";
        assert_eq!(forced_edid_connector(line), Some("HDMI-A-1"));
        assert_eq!(
            forced_edid_connector("drm.edid_firmware=edid/panel.bin"),
            None
        );
        assert_eq!(forced_edid_connector("quiet"), None);
    }

    #[test]
    fn connectors_are_card_number_dash() {
        assert!(is_connector("card0-HDMI-A-1"));
        assert!(is_connector("card12-DSI-1"));
        assert!(!is_connector("card0"));
        assert!(!is_connector("renderD128"));
        assert!(!is_connector("card-x"));
    }
}

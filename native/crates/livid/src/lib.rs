// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "linux")]
use std::env;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod bt_up;
#[cfg(target_os = "linux")]
mod btd;
#[cfg(target_os = "linux")]
mod config;
#[cfg(all(target_os = "linux", feature = "imx6ul"))]
mod imx6ul;
#[cfg(target_os = "linux")]
mod ledd;
#[cfg(target_os = "linux")]
mod mfid;
#[cfg(target_os = "linux")]
mod netd;
#[cfg(all(target_os = "linux", feature = "screen"))]
mod screen;
#[cfg(all(target_os = "linux", feature = "usb-host"))]
mod usbd;
#[cfg(target_os = "linux")]
mod wifid;

#[cfg(target_os = "linux")]
fn board() -> (&'static str, &'static str) {
    let compatible = std::fs::read("/sys/firmware/devicetree/base/compatible").unwrap_or_default();
    let has = |c: &[u8]| compatible.windows(c.len()).any(|w| w == c);
    if has(b"axera,ax520") {
        return ("AX520 + AIC8800D80", "ax520_aic8800d80");
    }
    if has(b"livi,f133b-xfh") {
        return ("F133-XFH", "f133b_xfh");
    }
    if has(b"livi,link-x1600") {
        return ("X1600 + AIC8800D80", "x1600_aic8800d80");
    }
    #[cfg(feature = "imx6ul")]
    if has(b"livi,link-imx6ull") {
        return imx6ul::module();
    }
    ("V821B + AIC8800D80", "v821b_aic8800d80")
}

#[cfg(target_os = "linux")]
fn sdio_ids() -> Vec<String> {
    std::fs::read_dir("/sys/bus/sdio/devices")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("device")).ok())
        .map(|id| id.trim().to_string())
        .collect()
}

#[cfg(target_os = "linux")]
fn wifi_standards(target: &str) -> livi_link_ap::server::Standards {
    use livi_link_ap::server::Standards;
    match target {
        "v821b_aic8800d80" | "ax520_aic8800d80" | "x1600_aic8800d80" | "f133b_xfh" => Standards {
            vht: true,
            he: true,
        },
        "imx6ul_88w8987" | "imx6ul_rtl8822cs" | "imx6ul_rtl8822bs" | "imx6ul_bcm4354" => {
            Standards {
                vht: true,
                he: false,
            }
        }
        _ => Standards::default(),
    }
}

#[cfg(target_os = "linux")]
fn v821b_boot(image: &[u8], _now: &[u8]) -> Result<Vec<u8>, String> {
    let fit = [0xd0, 0x0d, 0xfe, 0xed];
    if image.starts_with(&fit) || image.starts_with(b"ANDROID!") {
        Ok(image.to_vec())
    } else {
        Err("neither a LIVI Link nor a vendor boot image".into())
    }
}

#[cfg(target_os = "linux")]
fn web_caps(args: &[String]) -> livi_web::WebCaps {
    let (model, target) = board();
    let slot = |typ, node: &str, magic: &[u8], size| livi_web::MtdSlot {
        typ,
        node: node.into(),
        magic: magic.to_vec(),
        size,
        stage: None,
        before_write: None,
    };
    let (led, flash) = match target {
        "f133b_xfh" => (
            false,
            livi_web::Flash {
                mtd: vec![
                    slot(1, "mtdblock1", b"sunxi-package", 0x41_0000),
                    slot(2, "mtdblock2", b"hsqs", 0xb4_0000),
                ],
                #[cfg(feature = "screen")]
                hand_over: Some(livi_web::HandOver {
                    take: screen::take,
                    give_back: screen::give_back,
                }),
                ..Default::default()
            },
        ),
        "ax520_aic8800d80" => (
            true,
            livi_web::Flash {
                mtd: vec![
                    slot(0, "mtdblock0", &[0xff, 0x00, 0xaa, 0x55], 0x8_0000),
                    slot(1, "mtdblock1", &[0xd0, 0x0d, 0xfe, 0xed], 0x34_0000),
                    slot(2, "mtdblock2", &[0xd0, 0x0d, 0xfe, 0xed], 0x34_0000),
                    slot(3, "mtdblock3", b"hsqs", 0x24_0000),
                    slot(4, "mtdblock4", b"hsqs", 0x24_0000),
                ],
                check: Some("/usr/sbin/sfc-sr".into()),
                ..Default::default()
            },
        ),
        "x1600_aic8800d80" => (
            true,
            livi_web::Flash {
                mtd: vec![
                    slot(0, "mtdblock0", &[0x06, 0x05, 0x04, 0x03], 0x8_0000),
                    slot(1, "mtdblock1", &[0xd0, 0x0d, 0xfe, 0xed], 0x40_0000),
                    slot(2, "mtdblock2", b"hsqs", 0xa0_0000),
                ],
                ..Default::default()
            },
        ),
        #[cfg(feature = "imx6ul")]
        t if t.starts_with("imx6ul_") => (
            false,
            livi_web::Flash {
                mtd: vec![
                    slot(3, "mtdblock3", &[0xd0, 0x0d, 0xfe, 0xed], 0x34_0000),
                    slot(4, "mtdblock4", b"hsqs", 0xbe_0000),
                ],
                ..Default::default()
            },
        ),
        _ => (
            true,
            livi_web::Flash {
                mtd: vec![
                    slot(0, "mtdblock0", &[0x6f, 0x00], 0x6_0000),
                    livi_web::MtdSlot {
                        stage: Some(v821b_boot),
                        ..slot(1, "mtdblock1", b"", 0x31_0000)
                    },
                    slot(2, "mtdblock2", b"", 0x31_0000),
                    slot(3, "mtdblock3", b"hsqs", 0x48_0000),
                ],
                required: vec![0, 1, 2],
                ..Default::default()
            },
        ),
    };
    livi_web::WebCaps {
        product: args.first().cloned().unwrap_or_else(|| "LIVI Link".into()),
        host: args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "livi-link.local".into()),
        model: model.into(),
        target: target.into(),
        modules: sdio_ids(),
        port: 80,
        wifi_iface: "wlan0".into(),
        host_iface: "usb0".into(),
        mfi: mfid::STATE.into(),
        bt: "hci0".into(),
        led,
        led_color: led && ledd::has_pixel(),
        flash,
        update_conf: livi_base::run::UPDATE_CONF.into(),
    }
}

#[cfg(target_os = "linux")]
pub fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let arg0 = args.first().map(|s| s.as_str()).unwrap_or("livid");
    let basename = Path::new(arg0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("livid");

    let (cmd, rest): (&str, Vec<String>) = if basename == "livid" {
        match args.get(1) {
            Some(sub) => (sub.as_str(), args[2..].to_vec()),
            None => {
                eprintln!(
                    "usage: livid <bt-up|bt-probe|btd|config|httpd|ledd|mdnsd|mfid|netd|usbd|wifid> [args…]"
                );
                return ExitCode::from(2);
            }
        }
    } else {
        (basename, args[1..].to_vec())
    };

    let rc = dispatch(cmd, rest).unwrap_or_else(|| {
        eprintln!("livid: unknown command '{cmd}'");
        2
    });
    ExitCode::from(rc.clamp(0, 255) as u8)
}

#[cfg(target_os = "linux")]
pub fn applet(name: &str) -> Option<ExitCode> {
    if name == "livid" {
        return Some(main());
    }
    let rc = dispatch(name, env::args().skip(1).collect())?;
    Some(ExitCode::from(rc.clamp(0, 255) as u8))
}

#[cfg(target_os = "linux")]
fn dispatch(cmd: &str, rest: Vec<String>) -> Option<i32> {
    Some(match cmd.strip_prefix("livi-").unwrap_or(cmd) {
        "bt-up" => bt_up::run(rest),
        "bt-probe" => exit_rc(livi_link_hci::probe()),
        "btd" => btd::run(rest),
        "httpd" => livi_web::run(web_caps(&rest)),
        "mdnsd" => exit_rc(livi_mdns::daemon::run(&rest)),
        "ledd" => ledd::run(rest),
        "netd" => netd::run(rest),
        "config" => config::run(rest),
        "mfid" => mfid::run(),
        #[cfg(feature = "usb-host")]
        "usbd" => usbd::run(),
        "wifid" => wifid::run(rest),
        #[cfg(feature = "screen")]
        "splash" => screen::splash(),
        _ => return None,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn main() -> ExitCode {
    eprintln!("livid runs on Linux");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
fn exit_rc(code: ExitCode) -> i32 {
    if code == ExitCode::SUCCESS { 0 } else { 1 }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use livi_link_ap::server::Standards;

    #[test]
    fn each_module_is_asked_only_for_what_it_speaks() {
        let ac_ax = Standards {
            vht: true,
            he: true,
        };
        assert_eq!(wifi_standards("v821b_aic8800d80"), ac_ax);
        assert_eq!(wifi_standards("ax520_aic8800d80"), ac_ax);
        assert_eq!(
            wifi_standards("imx6ul_rtl8822cs"),
            Standards {
                vht: true,
                he: false
            }
        );
        assert_eq!(
            wifi_standards("imx6ul_rtl8822bs"),
            Standards {
                vht: true,
                he: false
            }
        );
        assert_eq!(
            wifi_standards("imx6ul_bcm4354"),
            Standards {
                vht: true,
                he: false
            }
        );
        assert_eq!(
            wifi_standards("imx6ul_88w8987"),
            Standards {
                vht: true,
                he: false
            }
        );
        assert_eq!(wifi_standards("imx6ul_iw416"), Standards::default());
    }
}

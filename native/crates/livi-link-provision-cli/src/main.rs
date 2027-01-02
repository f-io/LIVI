// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

mod bootstrap;
mod usb;
mod v821b;
mod wire;
mod x1600;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use livi_link_provision::dongle::arm::ax520;
use livi_link_provision::dongle::arm::imx6ul::shell::{self, DEFAULT_HOST, Shell};
use livi_link_provision::dongle::arm::imx6ul::{self, boot, mtd, vendor};
use livi_link_provision::dongle::hook;
use livi_link_provision::dongle::link;
use livi_link_provision::dongle::probe::{Family, Probe};
use livi_link_provision::dongle::rescue;

fn pick_host() -> String {
    if let Ok(host) = std::env::var("LIVI_LINK_HOST") {
        return host;
    }
    if Shell::new(DEFAULT_HOST).reachable() {
        return DEFAULT_HOST.to_string();
    }
    shell::on_vendor_ap().unwrap_or(DEFAULT_HOST).to_string()
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return menu();
    };

    let result = match command {
        "detect" => {
            let d = livi_link_provision::detect::detect();
            println!("{}", d.label());
            Ok(true)
        }
        "dongle" => run_dongle(&args[1..]),
        _ => {
            eprintln!("{}", usage());
            return std::process::ExitCode::from(2);
        }
    };

    match result {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_dongle(args: &[String]) -> Result<bool, String> {
    let rest = args.get(2..).unwrap_or_default();
    match (
        args.first().map(String::as_str),
        args.get(1).map(String::as_str),
    ) {
        (Some("arm"), Some("imx6ul")) => run_imx6ul(rest),
        (Some("arm"), Some("ax520")) => run_ax520(rest),
        (Some("riscv"), Some("v821b")) => run_v821b(rest),
        (Some("mips"), Some("x1600")) => run_x1600(rest),
        (Some("backup"), _) => {
            let dir = args.get(1).map(PathBuf::from).unwrap_or_else(backup_dir);
            raw_backup_cmd(&dir).map(|_| true)
        }
        _ => Err(usage().to_string()),
    }
}

fn raw_backup_cmd(out_dir: &Path) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    let dir = livi_link_provision::dongle::backup::raw(&mut sh, out_dir)?;
    println!("wrote full backup to {}", livi_link_provision::tilde(&dir));
    Ok(())
}

fn run_imx6ul(args: &[String]) -> Result<bool, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage().to_string());
    };
    #[cfg(target_os = "linux")]
    livi_link_host::link::keep_addressed();
    let sh = Shell::new(&pick_host());
    match command {
        "backup" => {
            let dir = args.get(1).map(PathBuf::from).unwrap_or_else(backup_dir);
            mtd::backup(&sh, &dir, &|line| println!("== {line}")).map(|dir| {
                println!("== backup in {}", livi_link_provision::tilde(&dir));
                true
            })
        }
        "push" => match &args[1..] {
            [local, remote] => std::fs::read(local)
                .map_err(|e| format!("{local}: {e}"))
                .and_then(|data| {
                    let md5 = shell::md5_hex(&data);
                    sh.push(&data, remote, shell::PUSH_PORT, &md5).map(|()| {
                        println!("pushed {} bytes to {remote} ({md5})", data.len());
                        true
                    })
                }),
            _ => Err("usage: push <local> <remote>".to_string()),
        },
        "kernel" => match &args[1..] {
            [zimage, rest @ ..] if rest.iter().all(|a| a == "--write") => {
                let data = std::fs::read(zimage).map_err(|e| format!("{zimage}: {e}"))?;
                let plan = boot::prepare(&sh, &data, &backup_dir(), &report)?;
                println!(
                    "== zImage {} of {} bytes U-Boot reads, staging at {:#x}",
                    data.len(),
                    plan.layout.kernel_len,
                    plan.layout.staging
                );
                println!(
                    "== {}",
                    if plan.unchanged {
                        "kernel partition already holds this, only the conversion is left"
                    } else {
                        "kernel partition differs and will be written"
                    }
                );
                if rest.is_empty() {
                    println!("== dry run, add --write to write and reboot");
                    return Ok(true);
                }
                boot::install(&sh, &plan, &report).map(|()| true)
            }
            _ => Err("usage: kernel <zImage> [--write]".to_string()),
        },
        "own-uboot" => match &args[1..] {
            [bin, rest @ ..] if rest.iter().all(|a| a == "--write") => {
                let data = std::fs::read(bin).map_err(|e| format!("{bin}: {e}"))?;
                if !sh.reachable() && link::status(&sh.host()).is_some() {
                    println!("== switching the LIVI Link shell on");
                    sh.livi_shell_on()?;
                }
                let plan = boot::prepare_chainload(&sh, &data, &report)?;
                println!(
                    "== our U-Boot {} bytes -> flash 0x40000 ({} after padding)",
                    data.len(),
                    plan.bin.len()
                );
                println!(
                    "== chainload env -> 0x20000, clear 0x30000; vendor U-Boot jumps to 0x87800000"
                );
                if rest.is_empty() {
                    println!("== dry run, add --write to write and reboot");
                    return Ok(true);
                }
                boot::install_chainload(&sh, &plan, &report).map(|()| true)
            }
            _ => Err("usage: own-uboot <u-boot.bin> [--write]".to_string()),
        },
        "own-boot" => match &args[1..] {
            [bin, rest @ ..] => {
                let write = rest.iter().any(|a| a == "--write");
                let extras: Vec<&String> =
                    rest.iter().filter(|a| a.as_str() != "--write").collect();
                if extras.iter().any(|a| a.starts_with("--")) || extras.len() > 1 {
                    return Err("usage: own-boot <u-boot.bin> [lfwb] [--write]".to_string());
                }
                let uboot_bin = std::fs::read(bin).map_err(|e| format!("{bin}: {e}"))?;
                if !sh.reachable() && link::status(&sh.host()).is_some() {
                    println!("== switching the LIVI Link shell on");
                    sh.livi_shell_on()?;
                }
                let bundle_bytes = match extras.first() {
                    Some(p) => std::fs::read(p.as_str()).map_err(|e| format!("{p}: {e}"))?,
                    None => imx6ul_bundle(&sh)?.to_vec(),
                };
                let bundle = boot::read_bundle(&bundle_bytes)?;
                let (Some(kernel), Some(rootfs)) = (&bundle.kernel, &bundle.rootfs) else {
                    return Err(
                        "the bundle has to carry both the kernel and the rootfs".to_string()
                    );
                };
                let plan = boot::prepare_own_boot(&sh, &uboot_bin, kernel, rootfs, &report)?;
                println!(
                    "== our U-Boot {} B -> ubootmod (0x40000), kernel {} B -> boot (0xc0000), rootfs {} B -> rootfs (0x400000)",
                    uboot_bin.len(),
                    kernel.len(),
                    rootfs.len()
                );
                println!(
                    "== chainload env -> vendor uboot 0x20000, clear env; vendor U-Boot jumps to 0x87800000, our U-Boot boots the kernel from 0xc0000"
                );
                if !write {
                    println!("== dry run, add --write to write and reboot");
                    return Ok(true);
                }
                boot::install_own_boot(&sh, &plan, &backup_dir(), &report).map(|()| true)
            }
            _ => Err("usage: own-boot <u-boot.bin> [lfwb] [--write]".to_string()),
        },
        "convert" => imx6ul_convert(&sh).map(|()| true),
        "restore-set" => match args.get(1) {
            Some(d) => {
                if !sh.reachable() && link::status(&sh.host()).is_some() {
                    println!("== switching the LIVI Link shell on");
                    sh.livi_shell_on()?;
                }
                boot::restore_set(&sh, Path::new(d), &report).map(|()| true)
            }
            None => Err("usage: restore-set <backup dir>".to_string()),
        },
        "flash" => match &args[1..] {
            [lfwb, rest @ ..] if rest.iter().all(|a| a == "--write") => {
                let data = std::fs::read(lfwb).map_err(|e| format!("{lfwb}: {e}"))?;
                if rest.is_empty() {
                    let bundle = boot::read_bundle(&data)?;
                    let size = |i: &Option<Vec<u8>>| {
                        i.as_ref()
                            .map_or("none".into(), |d| format!("{} B", d.len()))
                    };
                    println!(
                        "== bundle: kernel {}, rootfs {}",
                        size(&bundle.kernel),
                        size(&bundle.rootfs)
                    );
                    println!("== the dongle runs: {:?}", imx6ul::running(&sh)?);
                    if let Some(kernel) = &bundle.kernel {
                        boot::check_fit(kernel)?;
                    }
                    boot::check_uboot(&sh, &report)?;
                    println!("== dry run, add --write to install");
                    return Ok(true);
                }
                let (transition, uboot) = imx6ul_own_boot()?;
                imx6ul::install(&sh, transition, uboot, &data, &backup_dir(), &report)
                    .map(|()| true)
            }
            _ => Err("usage: flash <lfwb> [--write]".to_string()),
        },
        "provision" => imx6ul_provision(args.get(1).map(Path::new)).map(|()| true),
        "restore" => imx6ul_back_to_stock(args.get(1).map(Path::new)).map(|()| true),
        "bootstrap" => bootstrap::boot_hook().map(|()| {
            println!("bootstrap written, replug the dongle to start its shell");
            true
        }),
        "sh" => sh
            .run(&args[1..].join(" "), Duration::from_secs(120))
            .map(|out| {
                println!("{out}");
                true
            }),
        "usbscan" => {
            for (v, p, name) in bootstrap::scan() {
                println!("{v:04x}:{p:04x}  {name}");
            }
            Ok(true)
        }
        _ => Err(usage().to_string()),
    }
}

fn run_ax520(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("info") => stock_info(),
        Some("install-shell") => stock_install_shell(),
        Some("verify-hw") => ax520_verify(),
        Some("selftest") => {
            let n = args
                .get(1)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3_211_264);
            ax520_selftest(n)
        }
        Some("backup") => {
            let dir = args.get(1).map(PathBuf::from).unwrap_or_else(backup_dir);
            ax520_backup(&dir)
        }
        Some("flash") => match args.get(1) {
            Some(path) => ax520_flash(&PathBuf::from(path)),
            None => Err("usage: dongle arm ax520 flash <path.lfwb>".to_string()),
        },
        Some("flash-link") => match args.get(1) {
            Some(path) => ax520_flash_link(&PathBuf::from(path)),
            None => Err("usage: dongle arm ax520 flash-link <path.lfwb>".to_string()),
        },
        Some("provision") => match args.get(1) {
            Some(path) => ax520_provision(Some(&PathBuf::from(path))),
            None => ax520_provision(None),
        },
        _ => Err(usage().to_string()),
    }
    .map(|_| true)
}

fn run_v821b(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("info") => stock_info(),
        Some("install-shell") => stock_install_shell(),
        Some("verify-hw") => v821b_verify(),
        Some("selftest") => {
            let n = args
                .get(1)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3_211_264);
            v821b_selftest(n)
        }
        Some("backup") => {
            let dir = args.get(1).map(PathBuf::from).unwrap_or_else(backup_dir);
            v821b_backup(&dir)
        }
        Some("flash") => match args.get(1) {
            Some(path) => v821b_flash(&PathBuf::from(path)),
            None => Err("usage: dongle riscv v821b flash <path.lfwb>".to_string()),
        },
        Some("ramboot") => v821b_recovery(args.get(1).map(PathBuf::from).as_ref()),
        Some("usbflash") => v821b_usbflash(args.get(1).map(PathBuf::from).as_ref()),
        Some("provision") => match args.get(1) {
            Some(path) => v821b_provision(Some(&PathBuf::from(path))),
            None => v821b_provision(None),
        },
        _ => Err(usage().to_string()),
    }
    .map(|_| true)
}

fn run_x1600(args: &[String]) -> Result<bool, String> {
    let report = |line: &str| println!("== {line}");
    match args.first().map(String::as_str) {
        Some("info") => {
            let rom = x1600::BootRom::open()?;
            println!("{}", rom.cpu_info()?);
            Ok(())
        }
        Some("usbboot") => {
            x1600::enter_usb_boot()?;
            let rom = x1600::BootRom::wait_present(Duration::from_secs(15))?;
            println!("BootROM up: {}", rom.cpu_info()?);
            Ok(())
        }
        Some("ramboot") => match (args.get(1), args.get(2), args.get(3)) {
            (Some(tpl), Some(kernel), Some(proper)) => x1600::ram_boot_recovery(
                &x1600::read_tpl(Path::new(tpl))?,
                &x1600::read_fit(Path::new(kernel))?,
                &x1600::read_proper(Path::new(proper))?,
                &report,
            ),
            _ => Err("usage: dongle mips x1600 ramboot <tpl> <kernel.fit> <uboot-proper>".into()),
        },
        Some("write") => match (args.get(1).and_then(|n| n.parse::<u8>().ok()), args.get(2)) {
            (Some(mtd), Some(p)) => {
                let data = std::fs::read(p).map_err(|e| format!("read {p}: {e}"))?;
                x1600::write_partition(mtd, &data, &report)
            }
            _ => Err("usage: dongle mips x1600 write <mtd index> <image>".into()),
        },
        Some("flash") => {
            let file;
            let bundle = match args.get(1) {
                Some(p) => {
                    file = std::fs::read(p).map_err(|e| format!("read {p}: {e}"))?;
                    file.as_slice()
                }
                None => link::bundle(livi_link_provision::dongle::mips::x1600::TARGET).ok_or(
                    "no x1600_aic8800d80 firmware baked in, this is a local build without CI assets",
                )?,
            };
            x1600::provision(bundle, &report)
        }
        _ => Err(usage().to_string()),
    }
    .map(|_| true)
}

const VERSION: &str = match option_env!("LIVI_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const BUILD: Option<&str> = option_env!("LIVI_BUILD");

enum Found {
    StockCpc,
    Net(livi_link_provision::detect::Detected),
    LinkOnUsb(bootstrap::LinkOnUsb),
    Fel(Result<(), String>),
    Nothing,
}

fn wait_for_dongle() -> Found {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};

    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();

    let usb = {
        let stop = Arc::clone(&stop);
        let tx = tx.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if bootstrap::stock_dongle_once() {
                    let _ = tx.send(Found::StockCpc);
                    return;
                }
                if v821b::Fel::present() {
                    let _ = tx.send(Found::Fel(v821b::Fel::open().map(drop)));
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        })
    };
    {
        let stop = Arc::clone(&stop);
        let tx = tx.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let d = livi_link_provision::detect::detect();
                if !matches!(d, livi_link_provision::detect::Detected::Nothing) {
                    let _ = tx.send(Found::Net(d));
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }
    drop(tx);

    let found = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or(Found::Nothing);
    stop.store(true, Ordering::Relaxed);
    let _ = usb.join();
    match found {
        Found::Nothing => bootstrap::livi_link_on_usb().map_or(Found::Nothing, Found::LinkOnUsb),
        found => found,
    }
}

fn menu() -> std::process::ExitCode {
    use livi_link_provision::detect::Detected;
    #[cfg(target_os = "linux")]
    livi_link_host::link::keep_addressed();
    loop {
        println!("\nsearching for a dongle (USB and network)…");
        let mut fel = None;
        let (stock_usb, link_usb, detected) = match wait_for_dongle() {
            Found::Fel(state) => {
                fel = Some(state);
                (false, None, Detected::Nothing)
            }
            Found::StockCpc => (true, None, Detected::Nothing),
            Found::Net(d) => (false, None, d),
            Found::LinkOnUsb(usb) => (false, Some(usb), Detected::Nothing),
            Found::Nothing => (false, None, Detected::Nothing),
        };
        let wifi_only = link_usb == Some(bootstrap::LinkOnUsb::NoNcm);
        let link_ncm = link_usb == Some(bootstrap::LinkOnUsb::Ncm);
        match BUILD {
            Some(build) => println!("\nLIVI Link provisioning tool v{VERSION} ({build})"),
            None => println!("\nLIVI Link provisioning tool v{VERSION}"),
        }
        if let Some(state) = &fel {
            match state {
                Ok(()) => println!("Detected: V821B dongle in USB boot (FEL)"),
                Err(e) => println!("Detected: a dongle in USB boot, but it does not open: {e}"),
            }
        } else if stock_usb {
            println!("Detected: i.MX6UL dongle in stock firmware, on USB (no shell yet)");
        } else {
            match link_usb {
                Some(bootstrap::LinkOnUsb::NoNcm) => println!(
                    "Detected: i.MX6UL dongle with the bootstrap, its kernel has no network over USB (no NCM)"
                ),
                Some(bootstrap::LinkOnUsb::Ncm) => {
                    println!("Detected: LIVI Link on USB, but this computer has no network to it")
                }
                None => println!("Detected: {}", detected.label()),
            }
        }

        let opened = matches!(detected, Detected::DongleStock { .. })
            && livi_link_provision::dongle::shell::is_up();
        let family = if opened { family_of_shell() } else { None };
        match &detected {
            Detected::DongleStock { .. } => match family {
                Some(_) => println!("  1  provision LIVI Link (backup current firmware first)"),
                None if opened => {
                    println!("  1  look at this dongle's hardware (no LIVI Link image for it yet)");
                }
                None => println!(
                    "  1  open this dongle, check its hardware, then provision LIVI Link (backup current firmware first)"
                ),
            },
            Detected::LiviLink { target, .. } => {
                if target.starts_with("imx6ul_") {
                    println!("  1  convert LIVI Link to own-boot");
                    println!("  2  back to the vendor firmware (from backup)");
                } else {
                    println!("  1  update LIVI Link");
                }
            }
            Detected::Imx6ul { .. } => {
                println!("  1  install LIVI Link (backup current firmware first)");
                println!("  2  back to the vendor firmware (from backup)");
            }
            Detected::Rescue { .. } => println!("  1  write LIVI Link again"),
            Detected::Nothing if matches!(fel, Some(Ok(()))) => {
                println!("  1  write LIVI Link over USB boot (backup vendor firmware first)");
            }
            Detected::Nothing if stock_usb => {
                println!("  1  bootstrap + install LIVI Link (over USB)");
            }
            Detected::Nothing if wifi_only => {
                println!("  1  install LIVI Link over the dongle's Wi-Fi");
            }
            Detected::Nothing if link_ncm => {
                println!("  1  go on with the install over USB");
            }
            Detected::Nothing => {}
        }
        println!("  q  quit");
        print!("> ");
        let _ = std::io::Write::flush(&mut std::io::stdout());

        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() {
            return std::process::ExitCode::SUCCESS;
        }
        let outcome: Result<(), String> = match (line.trim(), &detected) {
            ("1", Detected::DongleStock { .. }) => match stock_provision(family) {
                Ok(true) => return std::process::ExitCode::SUCCESS,
                Ok(false) => Ok(()),
                Err(e) => Err(e),
            },
            ("1", Detected::Imx6ul { .. }) => match imx6ul_provision(None) {
                Ok(()) => return std::process::ExitCode::SUCCESS,
                Err(e) => Err(e),
            },
            ("1", Detected::Nothing) if matches!(fel, Some(Ok(()))) => match v821b_usbflash(None) {
                Ok(()) => return std::process::ExitCode::SUCCESS,
                Err(e) => Err(e),
            },
            ("1", Detected::Nothing) if stock_usb || wifi_only || link_ncm => {
                match imx6ul_provision(None) {
                    Ok(()) => return std::process::ExitCode::SUCCESS,
                    Err(e) => Err(e),
                }
            }
            ("1", Detected::Rescue { family }) => match rescue_reflash(*family) {
                Ok(()) => return std::process::ExitCode::SUCCESS,
                Err(e) => Err(e),
            },
            ("2", Detected::LiviLink { target, .. }) if target.starts_with("imx6ul_") => {
                match imx6ul_back_to_stock(None) {
                    Ok(()) => return std::process::ExitCode::SUCCESS,
                    Err(e) => Err(e),
                }
            }
            ("2", Detected::Imx6ul { .. }) => match imx6ul_back_to_stock(None) {
                Ok(()) => return std::process::ExitCode::SUCCESS,
                Err(e) => Err(e),
            },
            ("1", Detected::LiviLink { .. }) => match update_livi_link() {
                Ok(()) => return std::process::ExitCode::SUCCESS,
                Err(e) => Err(e),
            },
            ("q" | "quit" | "", _) => return std::process::ExitCode::SUCCESS,
            (other, _) => Err(format!("no such choice: {other}")),
        };
        if let Err(e) = outcome {
            eprintln!("error: {e}");
        }
    }
}

fn imx6ul_provision(lfwb: Option<&Path>) -> Result<(), String> {
    let given = lfwb
        .map(|path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display())))
        .transpose()?;
    let host = pick_host();
    let sh = Shell::new(&host);
    if !sh.reachable() {
        if bootstrap::livi_link_on_usb().is_none() {
            println!("== this dongle has no way in yet, so it needs one unplug and plug back in");
            println!("== writing the bootstrap over USB");
            bootstrap::boot_hook()?;
            ask("unplug the dongle, plug it back in, then press enter")?;
            println!("== waiting, it takes about half a minute after the dongle has booted");
        }
        wait_for_shell(&sh)?;
    }
    let ready = imx6ul_ready(&sh);
    match (remove_bootstrap(&sh), &ready) {
        (Ok(true), Ok(())) => println!("== bootstrap removed again"),
        (Ok(true), Err(_)) => {
            println!("== bootstrap removed again, the dongle starts as before")
        }
        (Ok(false), _) => {}
        (Err(e), Ok(())) => return Err(e),
        (Err(e), Err(_)) => println!("== the bootstrap could not be removed: {e}"),
    }
    ready?;
    let bundle = match given {
        Some(bundle) => bundle,
        None => imx6ul_bundle(&sh)?.to_vec(),
    };
    let (transition, uboot) = imx6ul_own_boot()?;
    imx6ul::install(&sh, transition, uboot, &bundle, &backup_dir(), &report)?;
    let now = wait_for_livi_link(&host)?;
    println!(
        "\n== done, the dongle runs LIVI Link {} ({}) and is safe to unplug",
        now.version, now.build
    );
    Ok(())
}

fn imx6ul_ready(sh: &Shell) -> Result<(), String> {
    if imx6ul::running(sh)? == imx6ul::Running::Vendor && !boot::key_fits(sh, &report)? {
        imx6ul_vendor_again(sh)?;
    }
    Ok(())
}

fn remove_bootstrap(sh: &Shell) -> Result<bool, String> {
    let hooked = sh.sh(&format!(
        "[ -e {} ] && echo yes || echo no",
        bootstrap::BOOT_HOOK
    ))?;
    if hooked.trim() != "yes" {
        return Ok(false);
    }
    let carrier = bootstrap::carrier_body().as_bytes();
    sh.push(
        carrier,
        bootstrap::CARRIER,
        shell::PUSH_PORT,
        &shell::md5_hex(carrier),
    )?;
    sh.sh(&format!(
        "chmod 755 {}; rm -f {}; sync",
        bootstrap::CARRIER,
        bootstrap::BOOT_HOOK
    ))?;
    Ok(true)
}

fn imx6ul_vendor_again(sh: &Shell) -> Result<(), String> {
    println!("== this dongle's U-Boot block is still the factory one, LIVI Link cannot read it");
    println!(
        "== the vendor's own updater rewrites it for this dongle, so its firmware goes on first"
    );
    let unit = vendor::unit(sh)?;
    println!(
        "== {} {}, serial {}, made {}",
        unit.model, unit.version, unit.serial, unit.mfd
    );
    let offer = vendor::find(&unit)?;
    if offer.newer_than(&unit) {
        println!("== the vendor's server has the newer {}", offer.version);
    } else if offer.older_than(&unit) {
        println!(
            "== the vendor's server has only {}, older than the installed {}",
            offer.version, unit.version
        );
        if !ask("install it anyway? [y/N]")?.eq_ignore_ascii_case("y") {
            return Err("nothing was changed on the dongle".into());
        }
    } else {
        println!("== installing {} again", offer.version);
    }
    let image = vendor::download(&unit, &offer, &ota_cache_dir(), &report)?;
    let dir = mtd::backup(sh, &backup_dir(), &report)?;
    println!(
        "== current firmware saved in {}",
        livi_link_provision::tilde(&dir)
    );
    vendor::reinstall(sh, &unit, &image, &report)?;

    let gone = Instant::now();
    while sh.reachable() && gone.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("== waiting for the dongle to come back with the vendor firmware");
    let start = Instant::now();
    let mut usb_since = None;
    while start.elapsed() < Duration::from_secs(300) && !sh.reachable() {
        if usb_since.is_none() && bootstrap::stock_dongle_once() {
            usb_since = Some(Instant::now());
        }
        if usb_since.is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            break;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    if !sh.reachable() {
        println!("== the update took the shell with it, writing the bootstrap again");
        bootstrap::boot_hook()?;
        ask("unplug the dongle, plug it back in, then press enter")?;
        wait_for_shell(sh)?;
    }
    if !boot::key_fits(sh, &report)? {
        return Err(
            "the vendor firmware is on again, but its U-Boot block still does not unpack with this dongle's key"
                .into(),
        );
    }
    println!("== the U-Boot block now carries this dongle's key");
    Ok(())
}

fn rescue_reflash(family: Family) -> Result<(), String> {
    let mut sh = Shell::new(DEFAULT_HOST);
    rescue::reflash(&mut sh, family)?;
    let now = wait_for_livi_link(DEFAULT_HOST)?;
    println!(
        "\n== done, the dongle runs LIVI Link {} ({}) and is safe to unplug",
        now.version, now.build
    );
    Ok(())
}

fn imx6ul_back_to_stock(dir: Option<&Path>) -> Result<(), String> {
    let sh = Shell::new(&pick_host());
    if !sh.reachable() && link::status(&sh.host()).is_some() {
        println!("== switching the LIVI Link shell on for the restore");
        sh.livi_shell_on()?;
    }
    let stock = imx6ul::restore::find(&sh, &backup_dir(), dir, &report)?;
    println!(
        "== the backup of this dongle: {}",
        livi_link_provision::tilde(&stock.dir)
    );
    let answer = ask("write the vendor firmware back, LIVI Link is gone afterwards? [y/N]")?;
    if !answer.eq_ignore_ascii_case("y") {
        println!("== left as it is");
        return Ok(());
    }
    imx6ul::back_to_stock(&sh, &stock, &report)?;
    println!(
        "\n== done, the dongle starts its vendor firmware, leave it plugged in until it is up"
    );
    Ok(())
}

fn imx6ul_bundle(sh: &Shell) -> Result<&'static [u8], String> {
    let target = imx6ul::module_target(sh)?.unwrap_or_else(|| {
        println!(
            "== there is no build for this dongle's Wi-Fi module yet, the IW416 one runs all but Wi-Fi and Bluetooth"
        );
        "imx6ul_iw416"
    });
    println!("== firmware {target}");
    link::bundle(target).ok_or_else(|| {
        format!("no {target} firmware baked in, this is a local build without CI assets")
    })
}

fn imx6ul_own_boot() -> Result<(&'static [u8], &'static [u8]), String> {
    let transition = imx6ul::transition()
        .ok_or("no imx6ul transition kernel baked in, this is a local build without CI assets")?;
    let uboot = imx6ul::uboot()
        .ok_or("no imx6ul u-boot baked in, this is a local build without CI assets")?;
    Ok((transition, uboot))
}

fn imx6ul_convert(sh: &Shell) -> Result<(), String> {
    if !sh.reachable() && link::status(&sh.host()).is_some() {
        sh.livi_shell_on()?;
    }
    let (transition, uboot) = imx6ul_own_boot()?;
    let bundle = imx6ul_bundle(sh)?;
    println!(
        "Updating your LIVI Link. This takes a few minutes and restarts the device a couple of times \
         — keep it plugged in and do not switch it off."
    );
    let say = |line: &str| {
        if line.contains("staging the own-boot kernel") {
            println!("  Step 1 of 3: preparing the new system …");
        } else if line.contains("writing our U-Boot and the FIT kernel") {
            println!("  Step 2 of 3: writing the firmware …");
        } else if line.contains("chainloads our U-Boot") {
            println!("  Step 3 of 3: finishing up …");
        }
    };
    imx6ul::install(sh, transition, uboot, bundle, &backup_dir(), &say)?;
    println!("Done — your LIVI Link is running the new firmware.");
    Ok(())
}

fn update_livi_link() -> Result<(), String> {
    let host = pick_host();
    let before = link::status(&host).ok_or("the dongle does not answer as LIVI Link")?;
    if before.target.starts_with("imx6ul_") {
        return imx6ul_convert(&Shell::new(&host));
    }
    let bundle = link::bundle(&before.target)
        .ok_or_else(|| format!("this tool carries no firmware for {}", before.target))?;
    println!(
        "== {} runs {} ({}), uploading {} bytes",
        before.model,
        before.version,
        before.build,
        bundle.len()
    );
    let done = match link::update(&host, bundle) {
        Ok(done) => done,
        Err(e) => {
            let refused = link::refused(&e);
            if before.target == Family::V821b.target() && (refused.is_some() || link::cut_off(&e)) {
                println!(
                    "== the firmware on the dongle cannot replace its boot loader, installing over USB boot"
                );
                return v821b_usbflash(None);
            }
            let typ = refused.ok_or(e)?;
            if before.target.starts_with("imx6ul_") {
                println!(
                    "== the firmware on the dongle does not take this bundle yet, installing it from the rescue system"
                );
                return imx6ul_provision(None);
            }
            if before.target == ax520::TARGET {
                println!(
                    "== the web updater cannot replace the boot loader, writing the whole flash over a shell"
                );
                return ax520_relink_full(&host);
            }
            println!(
                "== the firmware on the dongle does not take image type {typ} yet, the rest of the bundle brings one that does"
            );
            let first = link::update(&host, &link::without(bundle, typ)?)?;
            println!("== {first}");
            if first.contains("rebooting") {
                back_after_reboot(&host)?;
            }
            println!("== uploading the whole bundle");
            link::update(&host, bundle)?
        }
    };
    println!("== {done}");
    if done.contains("rebooting") {
        let now = back_after_reboot(&host)?;
        println!(
            "\n== done, the dongle runs LIVI Link {} ({})",
            now.version, now.build
        );
    }
    Ok(())
}

fn back_after_reboot(host: &str) -> Result<link::Status, String> {
    let gone = Instant::now();
    while link::status(host).is_some() && gone.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_secs(1));
    }
    wait_for_livi_link(host)
}

fn wait_for_livi_link(host: &str) -> Result<link::Status, String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(240) {
        if let Some(status) = link::status(host) {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err("the dongle did not come back as LIVI Link within four minutes".into())
}

/// Rounds of the wait for the shell with nothing on USB, before the dongle's Wi-Fi is asked for.
const USB_SILENT: u32 = 15;

fn wait_for_shell(sh: &Shell) -> Result<(), String> {
    let mut asked = false;
    let mut unseen = 0;
    for _ in 0..60 {
        if sh.port_open(shell::TELNET_PORT) {
            println!("== shell is up");
            return Ok(());
        }
        if let Some(host) = shell::on_vendor_ap() {
            sh.move_to(host);
            println!("== shell is up at {host}");
            return Ok(());
        }
        match bootstrap::livi_link_on_usb() {
            Some(bootstrap::LinkOnUsb::NoNcm) => {
                return shell_over_wifi(
                    sh,
                    "the dongle's kernel has no network over USB (no NCM), its Wi-Fi is the way in",
                );
            }
            Some(bootstrap::LinkOnUsb::Ncm) => {
                unseen = 0;
                if let Some(host) = link_local_shell(&mut asked) {
                    sh.move_to(&host);
                    println!("== shell is up on {host}");
                    return Ok(());
                }
            }
            None if bootstrap::stock_dongle_once() => unseen = 0,
            None => {
                unseen += 1;
                if unseen == USB_SILENT {
                    return shell_over_wifi(
                        sh,
                        "the dongle does not show up on USB, its kernel likely offers nothing \
                         there, its Wi-Fi is the way in",
                    );
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err(match bootstrap::livi_link_on_usb() {
        Some(bootstrap::LinkOnUsb::Ncm) => format!(
            "the bootstrap is up and offers a network over USB, but this computer did not bring it \
             up, check that its new network interface got an address next to {}",
            shell::DEFAULT_HOST
        ),
        _ => "no shell after two minutes, see LIVI-LINK.md".into(),
    })
}

fn link_local_shell(asked: &mut bool) -> Option<String> {
    let iface = bootstrap::link_iface()?;
    if !bootstrap::iface_up(&iface) && !bootstrap::bring_up(&iface) {
        if !*asked {
            println!("== {iface} is down, this computer does not bring it up by itself, run:");
            println!("   sudo ip link set {iface} up");
            *asked = true;
        }
        return None;
    }
    let host = format!(
        "{}%{iface}",
        bootstrap::link_local(bootstrap::BOOTSTRAP_MAC)
    );
    Shell::new(&host)
        .port_open(shell::TELNET_PORT)
        .then_some(host)
}

fn shell_over_wifi(sh: &Shell, why: &str) -> Result<(), String> {
    println!("== {why}");
    ask("join the dongle's own Wi-Fi from this computer, then press enter")?;
    for _ in 0..30 {
        if let Some(host) = shell::on_vendor_ap() {
            sh.move_to(host);
            println!("== shell is up at {host}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err("no shell on the dongle's Wi-Fi either, see LIVI-LINK.md".into())
}

fn ask(what: &str) -> Result<String, String> {
    print!("{what}: ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    Ok(line.trim().to_string())
}

fn report(line: &str) {
    println!("== {line}");
}

fn usage() -> &'static str {
    "usage: livi-link-provision [detect]
  dongle backup [dir]  full raw dump of every mtd partition, for hardware without a target yet
  dongle arm imx6ul  provision [lfwb] | restore [backup dir] | flash <lfwb> [--write] | kernel <zImage> [--write] | own-uboot <u-boot.bin> [--write] | own-boot <u-boot.bin> [lfwb] [--write] | convert | restore-set <backup dir> | backup [dir] | push <local> <remote> | sh 'CMD' | bootstrap | usbscan
  dongle arm ax520   info | install-shell | verify-hw | selftest [N] | backup [dir] | flash <lfwb> | provision [lfwb]
  dongle riscv v821b info | install-shell | verify-hw | selftest [N] | backup [dir] | flash <lfwb> | provision [lfwb] | ramboot [lfwb] | usbflash [lfwb]
  dongle mips x1600  info | usbboot | ramboot <tpl> <kernel.fit> <uboot-proper> | flash [bundle.lfwb] | write <mtd> <image>"
}

fn backup_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let base = if cfg!(target_os = "macos") {
        PathBuf::from(home).join("Library/Application Support/LIVI/backup")
    } else {
        std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(home).join(".local/share"))
            .join("LIVI")
    };
    base.join("dongle-backup")
}

fn family_of_shell() -> Option<Family> {
    probe_shell().ok().and_then(|probe| probe.family())
}

fn stock_provision(known: Option<Family>) -> Result<bool, String> {
    let family = match known {
        Some(family) => family,
        None => {
            let Some(family) = open_unknown()? else {
                return Ok(false);
            };
            let answer = ask(&format!(
                "back up the current firmware and flash LIVI Link for the {} now? [y/N]",
                family.name()
            ))?;
            if !answer.eq_ignore_ascii_case("y") {
                println!("== nothing was flashed, the shell stays open");
                return Ok(false);
            }
            family
        }
    };
    match family {
        Family::V821b => v821b_provision(None)?,
        Family::Ax520 => ax520_provision(None)?,
    }
    Ok(true)
}

fn probe_shell() -> Result<Probe, String> {
    if !livi_link_provision::dongle::shell::is_up() {
        return Err("the dongle has no shell yet".into());
    }
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(30)?;
    Probe::run(&mut sh)
}

fn ota_cache_dir() -> PathBuf {
    backup_dir().with_file_name("ota-cache")
}

fn open_unknown() -> Result<Option<Family>, String> {
    hook::install_bindshell(&ota_cache_dir())?;
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(300)?;
    let probe = Probe::run(&mut sh)?;
    let report = probe.report();
    println!("\n{report}");

    let dir = backup_dir().with_file_name("dongle-probe");
    let file = dir.join(format!(
        "probe-{}.txt",
        livi_link_provision::dongle::lfwb::stamp()
    ));
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, &report)) {
        Ok(()) => println!("== saved {}", livi_link_provision::tilde(&file)),
        Err(e) => println!("== could not save the report: {e}"),
    }
    let family = probe.family();
    match family {
        Some(family) => println!("== this is a {}", family.name()),
        None => {
            println!(
                "== No LIVI Link image for this hardware yet. Feel free to open an issue with the backup and the report attached."
            );
            let dump = ask("Would you like to dump the stock image? [y/N]")?;
            if dump.eq_ignore_ascii_case("y") {
                match livi_link_provision::dongle::backup::raw(&mut sh, &backup_dir()) {
                    Ok(dir) => println!(
                        "== saved full backup to {}",
                        livi_link_provision::tilde(&dir)
                    ),
                    Err(e) => println!("== backup failed: {e}"),
                }
            }
            let remove = ask("Remove the bind-shell and restore stock? [y/N]")?;
            if remove.eq_ignore_ascii_case("y") {
                match hook::restore_stock(&ota_cache_dir()) {
                    Ok(()) => println!("== stock restored, the bind-shell is gone"),
                    Err(e) => println!("== could not restore stock: {e}"),
                }
            }
        }
    }
    Ok(family)
}

fn stock_info() -> Result<(), String> {
    let info = livi_link_provision::dongle::web::host()?;
    println!("name:    {}", info.name);
    println!("appver:  {}", info.sys.appver);
    println!("sn:      {}", info.sn);
    println!("wifi:    {}", info.wifi);
    println!("otp:     {}", info.otp);
    println!("led:     {}", info.sys.led);
    println!("update:  {}", info.update);
    let project = livi_link_provision::dongle::hook::ly_project(&info.sys.appver);
    match &project {
        Some(p) => println!("project: {p}"),
        None => println!("project: (couldn't parse from appver)"),
    }
    println!(
        "bootstrap: made from the vendor's update for this project, {}",
        livi_link_provision::dongle::ota::version_url(&info.sys.appver)
            .unwrap_or_else(|| "no address for it".to_string())
    );
    Ok(())
}

fn stock_install_shell() -> Result<(), String> {
    hook::install_bindshell(&ota_cache_dir())?;
    println!("done — bind-shell should come up on 2323 shortly");
    Ok(())
}

fn v821b_verify() -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    let hw = livi_link_provision::dongle::riscv::v821b::verify_hardware(&mut sh)?;
    println!("--- /proc/cpuinfo ---\n{}\n", hw.cpuinfo_head);
    println!("--- /proc/mtd ---\n{}\n", hw.proc_mtd);
    println!("--- aic8800 modules ---\n{}\n", hw.aic_modules);
    if hw.looks_like_v821b_aic8800d80() {
        println!("hardware: V821B + AIC8800D80 (as expected)");
        Ok(())
    } else {
        Err("hardware check failed — not a V821B+AIC8800D80".into())
    }
}

fn v821b_selftest(size: usize) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    livi_link_provision::dongle::riscv::v821b::stream_in_selftest(&mut sh, size)
}

fn v821b_backup(out_dir: &Path) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    livi_link_provision::dongle::riscv::v821b::backup_stock(&mut sh, out_dir)?;
    Ok(())
}

fn v821b_flash(lfwb: &Path) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    livi_link_provision::dongle::riscv::v821b::flash_lfwb(&mut sh, lfwb)?;
    Ok(())
}

fn v821b_bundle(lfwb: Option<&PathBuf>) -> Result<std::borrow::Cow<'static, [u8]>, String> {
    match lfwb {
        Some(path) => std::fs::read(path)
            .map(Into::into)
            .map_err(|e| format!("read {path:?}: {e}")),
        None => link::bundle(Family::V821b.target())
            .map(Into::into)
            .ok_or_else(|| {
                "no V821B firmware baked in, this is a local build without CI assets".into()
            }),
    }
}

fn v821b_recovery(lfwb: Option<&PathBuf>) -> Result<(), String> {
    v821b::recovery(&v821b_bundle(lfwb)?, &report)?;
    println!("== the recovery runs from RAM at {DEFAULT_HOST}, nothing was written");
    Ok(())
}

fn v821b_usbflash(lfwb: Option<&PathBuf>) -> Result<(), String> {
    if let Some(dir) = v821b::provision(&v821b_bundle(lfwb)?, &backup_dir(), &report)? {
        println!(
            "== vendor firmware saved in {}",
            livi_link_provision::tilde(&dir)
        );
    }
    let now = wait_for_livi_link(DEFAULT_HOST)?;
    println!(
        "\n== done, the dongle runs LIVI Link {} ({})",
        now.version, now.build
    );
    Ok(())
}

fn v821b_stock_to_fel(sh: &mut livi_link_provision::dongle::shell::BindShell) -> bool {
    use livi_link_provision::dongle::riscv::v821b::ENTER_FEL;
    if sh.run(ENTER_FEL).is_err()
        || sh
            .run("(sleep 1; sync; reboot -f) >/dev/null 2>&1 &")
            .is_err()
    {
        return false;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if v821b::Fel::present() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

fn v821b_provision(lfwb: Option<&PathBuf>) -> Result<(), String> {
    hook::install_bindshell(&ota_cache_dir())?;
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(300)?;
    let hw = livi_link_provision::dongle::riscv::v821b::verify_hardware(&mut sh)?;
    if !hw.looks_like_v821b_aic8800d80() {
        return Err(
            "hardware verify failed — not touching mtd. bind-shell stays open for you.".into(),
        );
    }
    println!("hw: V821B+AIC8800D80 ✓  → backup + flash");
    if v821b_stock_to_fel(&mut sh) {
        return v821b_usbflash(lfwb);
    }
    println!("== this firmware does not switch to FEL, writing from its own system");
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(300)?;
    let dir = backup_dir();
    livi_link_provision::dongle::riscv::v821b::backup_stock(&mut sh, &dir)?;
    match lfwb {
        Some(path) => livi_link_provision::dongle::riscv::v821b::flash_lfwb(&mut sh, path)?,
        None => livi_link_provision::dongle::riscv::v821b::flash_embedded(&mut sh)?,
    }
    println!("provision complete — dongle rebooting into LIVI Link");
    Ok(())
}

fn ax520_verify() -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    let hw = ax520::verify_hardware(&mut sh)?;
    println!("--- /proc/cpuinfo ---\n{}\n", hw.cpuinfo_head);
    println!("--- /proc/mtd ---\n{}\n", hw.proc_mtd);
    if hw.looks_like_ax520_aic8800d80() {
        println!("hardware: AX520 + AIC8800D80 (as expected)");
        Ok(())
    } else {
        Err("hardware check failed — not an AX520 with the stock partition table".into())
    }
}

fn ax520_selftest(size: usize) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    ax520::stream_in_selftest(&mut sh, size)
}

fn ax520_backup(out_dir: &Path) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    ax520::backup_stock(&mut sh, out_dir)?;
    Ok(())
}

fn ax520_flash(lfwb: &Path) -> Result<(), String> {
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(180)?;
    ax520::flash_lfwb(&mut sh, lfwb)?;
    Ok(())
}

fn ax520_flash_link(lfwb: &Path) -> Result<(), String> {
    let bytes = std::fs::read(lfwb).map_err(|e| format!("read {lfwb:?}: {e}"))?;
    let mut sh = Shell::new(&pick_host());
    if !sh.reachable() && link::status(&sh.host()).is_some() {
        println!("== switching the LIVI Link shell on");
        sh.livi_shell_on()?;
    }
    ax520::write_bundle(&mut sh, &bytes)?;
    println!("== restarting");
    let _ = sh.run(
        "(sleep 1; sync; reboot -f) >/dev/null 2>&1 &",
        Duration::from_secs(5),
    );
    Ok(())
}

fn ax520_relink_full(host: &str) -> Result<(), String> {
    let sh = Shell::new(host);
    sh.livi_shell_on()?;
    // The telnet shell mangles binary, so start a raw bind-shell on 2323 for the full-SPI write.
    let _ = sh.run(
        "pidof nc >/dev/null 2>&1 || nc -lk -p 2323 -e /bin/sh >/dev/null 2>&1 &",
        Duration::from_secs(5),
    );
    let mut bind = livi_link_provision::dongle::shell::BindShell::connect_to(host, 30)?;
    ax520::flash_embedded(&mut bind)?;
    let now = wait_for_livi_link(host)?;
    println!(
        "\n== done, the dongle runs LIVI Link {} ({})",
        now.version, now.build
    );
    Ok(())
}

fn ax520_provision(lfwb: Option<&PathBuf>) -> Result<(), String> {
    hook::install_bindshell(&ota_cache_dir())?;
    let mut sh = livi_link_provision::dongle::shell::BindShell::connect(300)?;
    let hw = ax520::verify_hardware(&mut sh)?;
    if !hw.looks_like_ax520_aic8800d80() {
        return Err(
            "hardware verify failed — not touching mtd. bind-shell stays open for you.".into(),
        );
    }
    println!("hw: AX520+AIC8800D80 ✓  → backup + flash");
    let dir = backup_dir();
    ax520::backup_stock(&mut sh, &dir)?;
    match lfwb {
        Some(path) => ax520::flash_lfwb(&mut sh, path)?,
        None => ax520::flash_embedded(&mut sh)?,
    }
    println!("provision complete — dongle rebooting into LIVI Link");
    Ok(())
}

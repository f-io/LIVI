// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use iap2_mfi::{AuthCoprocessor, NoCoprocessor};
use livi_core_proto::helper::{HelperSockets, HelperStart};
#[cfg(not(target_os = "android"))]
use livi_helper_stack::bonjour::Bonjour;
#[cfg(not(target_os = "android"))]
use livi_helper_stack::bringup::CpConfig;
use livi_helper_stack::ident::Transport;
use livi_helper_stack::livi_sock::{self, Broadcaster, LiviSockConfig};
use livi_helper_stack::mfi_async::SharedCoprocessor;
use livi_helper_stack::state::HelperState;
use tokio::sync::{oneshot, watch};

use crate::link::LinkPresence;
use crate::wired::{Dongle, Wired};

const SHUTDOWN: Duration = Duration::from_secs(2);
#[cfg(target_os = "android")]
const LINK_ANNOUNCE_CHECK: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Host {
    pub sockets: HelperSockets,
    pub mfi: PathBuf,
    pub lockdown: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub net: Option<Arc<livi_netstack::host::Host>>,
    #[cfg(target_os = "android")]
    pub phones: crate::wireless::Phones,
    #[cfg(target_os = "android")]
    pub close_phones: crate::wireless::Close,
    #[cfg(target_os = "android")]
    pub hotspot: crate::wireless::Hotspot,
    #[cfg(target_os = "android")]
    pub close_hotspot: crate::wireless::Close,
    #[cfg(target_os = "android")]
    pub drop_phone: livi_sock::DropLink,
    #[cfg(target_os = "android")]
    pub page_phone: crate::wireless::Page,
    pub bt_keys: PathBuf,
    #[cfg(target_os = "linux")]
    pub config: PathBuf,
}

struct Held {
    _bluez: Arc<watch::Sender<Option<livi_sock::Bluez>>>,
    #[cfg(not(target_os = "android"))]
    _bonjour: Option<Bonjour>,
    #[cfg(target_os = "linux")]
    _mdns: Option<Arc<std::sync::Mutex<Vec<livi_mdns::responder::Responder>>>>,
    #[cfg(all(target_os = "linux", feature = "bluez"))]
    bluetooth: Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)>,
}

impl Held {
    async fn release(self) {
        #[cfg(all(target_os = "linux", feature = "bluez"))]
        if let Some((stop, task)) = self.bluetooth {
            let _ = stop.send(true);
            let _ = tokio::time::timeout(SHUTDOWN, task).await;
        }
        #[cfg(target_os = "linux")]
        iap2_usbmux::restore_all_default_config();
    }
}

pub struct InProcessHelper {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl InProcessHelper {
    pub fn start(start: HelperStart, host: Host) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("helper")
            .build()?;
        let (stop, stopped) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("helper".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let held = serve(start, host);
                    let _ = stopped.await;
                    held.release().await;
                });
                runtime.shutdown_timeout(SHUTDOWN);
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for InProcessHelper {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn chip(start: &HelperStart, host: &Host) -> Option<Box<dyn AuthCoprocessor + Send>> {
    let _ = std::fs::remove_file(&host.sockets.mfi_chip);
    if let Some(files) = crate::mfi::open_in(&host.mfi) {
        return Some(Box::new(files));
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use livi_core_proto::helper::write_mfi_chip;
        use livi_core_proto::state::{MfiChip, MfiMiss};
        let gpio = start.settings.mfi_power_gpio;
        println!("[helper] looking for an MFi chip on I2C, power gpio={gpio}");
        match iap2_mfi::I2cCoprocessor::open(gpio) {
            Ok(mut chip) => {
                let found = MfiChip {
                    bus: chip.bus(),
                    address: chip.address(),
                    generation: chip.protocol_major().ok(),
                };
                println!(
                    "[helper] MFi on i2c-{} addr=0x{:02X}",
                    found.bus, found.address
                );
                write_mfi_chip(&host.sockets.mfi_chip, &Ok(found));
                return Some(Box::new(chip));
            }
            Err(e) => {
                println!("[helper] no MFi chip found: {e}");
                let miss = match e.miss() {
                    iap2_mfi::Miss::Empty => MfiMiss::Empty,
                    iap2_mfi::Miss::Busy => MfiMiss::Busy,
                    iap2_mfi::Miss::Denied => MfiMiss::Denied,
                };
                write_mfi_chip(&host.sockets.mfi_chip, &Err(miss));
            }
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = start;
    println!(
        "[helper] no MFi files in {}, CarPlay waits for a LIVI Link dongle's chip",
        host.mfi.display()
    );
    None
}

fn serve(start: HelperStart, host: Host) -> Held {
    #[cfg(target_os = "linux")]
    tokio::task::spawn_blocking(iap2_usbmux::drop_name_bound_profiles);
    let chip = chip(&start, &host);
    let own_chip = chip.is_some();
    #[cfg(target_os = "android")]
    let link_net = LinkNet::default();
    let link = watch_link(
        &host,
        #[cfg(target_os = "android")]
        &link_net,
    );
    let bt_adapter = start.settings.bt_adapter.as_str();
    let over_dongle =
        bt_adapter == livi_link_host::link::CHOICE || bt_adapter == livi_core_proto::helper::MODULE;
    let kernel_bt =
        cfg!(feature = "bluez") && livi_core_proto::helper::kernel_bluetooth(bt_adapter);
    let dongle_ap = start.settings.wifi_iface == livi_link_host::link::CHOICE;
    let dongle = crate::bt_dongle::Dongle::default();
    let pairing = livi_helper_stack::pairing::Pairing::default();
    let (offer, network) = watch::channel(false);
    #[cfg(target_os = "linux")]
    if start.settings.wireless_android_auto && bt_adapter != livi_core_proto::helper::MODULE {
        tokio::spawn(livi_helper_stack::pan::follow(host.config.clone(), offer));
    }
    #[cfg(not(target_os = "linux"))]
    drop(offer);
    let auth = SharedCoprocessor::new(chip.unwrap_or_else(|| Box::new(NoCoprocessor)));
    let (identity, cp) = crate::carplay(&start, Transport::Wired);
    #[cfg(all(target_os = "linux", feature = "bluez"))]
    let cp = if kernel_bt {
        livi_helper_stack::bringup::CpConfig {
            wifi_iface: crate::ap_iface(&start.settings.wifi_iface),
            ap_mac: dongle_ap.then(livi_link_host::ap::mac).flatten(),
            ap_on_air: dongle_ap
                .then_some(livi_link_host::ap::on_air as livi_helper_stack::bringup::AskOnAir),
            ..cp
        }
    } else {
        cp
    };
    let bcast = Broadcaster::default();
    let state = Arc::new(HelperState::default());
    let (bluez, bluez_later) = watch::channel(None);
    let bluez = Arc::new(bluez);
    let sco_sink = livi_helper_stack::sco::ScoSink::default();
    let over_link = livi_aa::dongle::Control::default();
    let (aa_events, wired_phones) =
        crate::aa::serve(&host.sockets, sco_sink.clone(), over_link.clone(), true);
    let on_link = crate::link_phone::AndroidAuto {
        control: over_link,
        sessions: host.sockets.sessions.clone(),
        events: aa_events.clone(),
    };
    let link_phones = link.clone();
    #[cfg_attr(not(target_os = "android"), allow(unused_variables))]
    let (carplay, android_auto) = (
        start.settings.wireless_carplay,
        start.settings.wireless_android_auto,
    );
    #[cfg(target_os = "android")]
    let wireless = (!over_dongle && (carplay || android_auto)).then(|| {
        (
            livi_helper_stack::ident::Identity {
                bt_mac: livi_base::hex::parse_mac(&start.device_id).unwrap_or(identity.bt_mac),
                ..identity.clone()
            },
            livi_helper_stack::bringup::CpConfig {
                transport: Transport::Wireless,
                ..cp.clone()
            },
        )
    });
    let sock = LiviSockConfig {
        path: host.sockets.carplay.clone(),
        identity: identity.clone(),
        cp: cp.clone(),
        disconnect: None,
        targets: None,
        cp_live: None,
        bt_mac_live: None,
    };
    #[cfg(all(target_os = "linux", feature = "bluez"))]
    let sock = if kernel_bt {
        LiviSockConfig {
            cp: livi_helper_stack::bringup::CpConfig {
                transport: Transport::Wireless,
                ..cp.clone()
            },
            cp_live: dongle_ap.then(|| {
                let base = livi_helper_stack::bringup::CpConfig {
                    transport: Transport::Wireless,
                    ..cp.clone()
                };
                Arc::new(move || crate::bluez::session_cp(&base, true)) as _
            }),
            ..sock
        }
    } else {
        sock
    };
    let wifi = crate::or(&start.settings.wifi_iface, "wlan0");
    let module = bt_adapter == livi_core_proto::helper::MODULE;
    let sock = if over_dongle && !kernel_bt {
        let (base, live_wifi) = (cp.clone(), wifi.clone());
        let dongle = dongle.clone();
        LiviSockConfig {
            bt_mac_live: Some(if module {
                livi_core_proto::helper::module_bt_mac
            } else {
                livi_link_host::ap::bt_mac
            }),
            cp: crate::dongle::wireless_config(&cp, &wifi),
            disconnect: Some(Arc::new(move |mac: String| {
                dongle.disconnect(&mac).map_err(Into::into)
            })),
            cp_live: Some(Arc::new(move || {
                crate::dongle::wireless_config(&base, &live_wifi)
            })),
            ..sock
        }
    } else {
        sock
    };
    #[cfg(target_os = "android")]
    let sock = match &wireless {
        Some((identity, base)) if carplay => {
            let (base, live_wifi) = (base.clone(), wifi.clone());
            LiviSockConfig {
                identity: identity.clone(),
                disconnect: Some(host.drop_phone.clone()),
                cp_live: Some(Arc::new(move || {
                    crate::dongle::wireless_config(&base, &live_wifi)
                })),
                ..sock
            }
        }
        _ => sock,
    };
    {
        let (auth, bcast, state) = (auth.clone(), bcast.clone(), state.clone());
        tokio::spawn(async move {
            if let Err(e) = livi_sock::serve(sock, auth, bluez_later, bcast, state).await {
                eprintln!("[helper] CarPlay socket ended: {e}");
            }
        });
    }
    let gone = {
        let dongle = dongle.clone();
        move || dongle.end()
    };
    crate::link::follow_link(link.clone(), auth.clone(), own_chip, bcast.clone(), gone);
    tokio::spawn(crate::link::identify_on_link(link.clone(), auth.clone()));
    if dongle_ap {
        tokio::spawn(crate::link::relay_stations(
            bcast.clone(),
            "the dongle's access point",
            |on| livi_link_host::ap::watch_stations(on),
        ));
    }
    #[cfg(target_os = "linux")]
    if !dongle_ap {
        let iface = crate::ap_iface(&start.settings.wifi_iface);
        tokio::spawn(crate::link::relay_stations(
            bcast.clone(),
            "the access point",
            move |on| livi_helper_stack::wifi_ap::watch_stations(&iface, on),
        ));
    }
    if over_dongle && !kernel_bt {
        let arrivals = crate::dongle::start_bluetooth(
            radios(&start, &host, pairing.clone(), network.clone()),
            link.clone(),
            state.clone(),
            dongle.clone(),
            aa_events.clone(),
            wired_phones.clone(),
            sco_sink.clone(),
        );
        if let Some(arrivals) = arrivals {
            tokio::spawn(crate::dongle::wireless_sessions(
                auth.clone(),
                identity.clone(),
                cp.clone(),
                bcast.clone(),
                arrivals,
                state.clone(),
                dongle.clone(),
                wifi.clone(),
            ));
            println!("[helper] wireless CarPlay over the dongle's bluetooth is on");
        }
    }
    #[cfg(any(target_os = "android", target_os = "linux"))]
    let airplay = crate::wired::Airplay {
        txt: livi_helper_stack::bonjour::txt_records(
            &livi_helper_stack::bringup::accessory_id(&cp).unwrap_or_default(),
            &cp.source_version,
            &start.public_key,
            &start.pairing_id,
        ),
        mirror: start.mirror.clone(),
    };
    #[cfg(target_os = "android")]
    if dongle_ap {
        tokio::spawn(announce_on_link(
            link.clone(),
            link_net.clone(),
            cp.clone(),
            airplay.clone(),
            carplay,
        ));
    }
    #[cfg(target_os = "android")]
    if wireless.is_none() {
        let close = host.close_phones.clone();
        tokio::task::spawn_blocking(move || close());
    }
    #[cfg(target_os = "android")]
    if dongle_ap || !(carplay || android_auto) {
        let close = host.close_hotspot.clone();
        tokio::task::spawn_blocking(move || close());
    } else if over_dongle {
        tokio::spawn(crate::wireless::hold_hotspot(
            host.hotspot.clone(),
            cp.clone(),
            airplay.clone(),
            carplay,
        ));
    }
    #[cfg(target_os = "android")]
    let shared_bluetooth = wireless.and_then(|(identity, cp)| {
        let android_auto = android_auto.then(|| {
            crate::aa::serve_wifi(
                livi_aa::consts::TCP_PORT,
                host.sockets.sessions.clone(),
                aa_events.clone(),
            );
            let hfp = livi_helper_stack::hfp::Hfp::default();
            hfp.set_events(aa_events.clone());
            crate::wireless::AndroidAuto {
                hfp,
                events: aa_events.clone(),
                wired: wired_phones.clone(),
            }
        });
        let bluetooth = android_auto.as_ref().map(|aa| {
            crate::wireless::bluetooth(
                host.page_phone.clone(),
                host.drop_phone.clone(),
                Some(aa.hfp.clone()),
            )
        });
        tokio::spawn(crate::wireless::listen(
            host.phones.clone(),
            (!dongle_ap).then(|| host.hotspot.clone()),
            host.page_phone.clone(),
            crate::wireless::Wireless {
                auth: auth.clone(),
                identity,
                cp,
                bcast: bcast.clone(),
                state: state.clone(),
                airplay: airplay.clone(),
                drop: host.drop_phone.clone(),
                wifi: wifi.clone(),
                carplay,
                android_auto,
            },
        ));
        bluetooth
    });
    #[cfg(not(target_os = "android"))]
    let shared_bluetooth = None;
    if !kernel_bt {
        serve_shared(
            &host.sockets.shared,
            shared_bluetooth,
            dongle_ap,
            pairing.clone(),
        );
    }
    #[cfg(all(target_os = "linux", feature = "bluez"))]
    let bluetooth = kernel_bt.then(|| {
        let (stop, stopped) = watch::channel(false);
        let b = crate::bluez::Bluetooth {
            adapter: start.settings.bt_adapter.clone(),
            wireless: livi_helper_stack::bt::Wireless {
                carplay: start.settings.wireless_carplay,
                android_auto: start.settings.wireless_android_auto,
            },
            sockets: host.sockets.clone(),
            auth: auth.clone(),
            identity: identity.clone(),
            cp: livi_helper_stack::bringup::CpConfig {
                transport: Transport::Wireless,
                ..cp.clone()
            },
            dongle_ap,
            bcast: bcast.clone(),
            state: state.clone(),
            bluez: bluez.clone(),
            aa_events: aa_events.clone(),
            wired_phones: wired_phones.clone(),
            sco_sink: sco_sink.clone(),
            pairing: pairing.clone(),
            network,
        };
        let shared = host.sockets.shared.clone();
        let fallback = pairing.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = crate::bluez::serve(b, stopped).await {
                eprintln!(
                    "[helper] no Bluetooth ({e}), wireless Android Auto and calls are off, wired Android Auto and CarPlay carry on"
                );
                serve_shared(&shared, None, dongle_ap, fallback);
            }
        });
        (stop, task)
    });
    #[cfg(target_os = "linux")]
    let mdns = (!dongle_ap && !livi_helper_stack::bonjour::avahi())
        .then(|| announce_on_ap(wifi.clone(), &cp, &airplay, carplay));
    #[cfg(target_os = "linux")]
    let bonjour = mdns
        .is_none()
        .then(|| announce(&cp, &start, bcast.clone()))
        .flatten();
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    let bonjour = announce(&cp, &start, bcast.clone());
    let wired = Wired {
        auth,
        identity,
        cp,
        dongle: Dongle {
            ap_mac: dongle_ap.then_some(livi_link_host::ap::mac as fn() -> Option<String>),
            bt_mac: (over_dongle && !kernel_bt)
                .then_some(livi_link_host::ap::bt_mac as fn() -> Option<[u8; 6]>),
        },
        bcast,
        state,
        link: if own_chip {
            LinkPresence::always()
        } else {
            link
        },
        lockdown: host.lockdown,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        net: host.net.clone(),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        airplay,
    };
    tokio::spawn(crate::link_phone::watch(
        link_phones,
        on_link,
        wired.clone(),
    ));
    #[cfg(any(target_os = "linux", target_os = "android"))]
    tokio::spawn(crate::wired::watch(wired));
    #[cfg(target_os = "macos")]
    tokio::spawn(crate::wired::watch_usbmuxd(wired));
    #[cfg(target_os = "ios")]
    tokio::spawn(crate::wired::watch_remote(wired));
    Held {
        _bluez: bluez,
        #[cfg(not(target_os = "android"))]
        _bonjour: bonjour,
        #[cfg(target_os = "linux")]
        _mdns: mdns,
        #[cfg(all(target_os = "linux", feature = "bluez"))]
        bluetooth,
    }
}

#[cfg(not(target_os = "android"))]
fn announce(cp: &CpConfig, start: &HelperStart, bcast: Broadcaster) -> Option<Bonjour> {
    if cp.airplay_port == 0 {
        eprintln!("[helper] LIVI opened no CarPlay port, CarPlay is not announced");
        return None;
    }
    match Bonjour::start(
        livi_helper_stack::bringup::accessory_id(cp).unwrap_or_default(),
        cp.airplay_port as u16,
        cp.source_version.clone(),
        start.public_key.clone(),
        start.pairing_id.clone(),
        start.mirror.clone(),
        bcast,
    ) {
        Ok(bonjour) => Some(bonjour),
        Err(e) => {
            eprintln!("[helper] bonjour start failed: {e}");
            None
        }
    }
}

/// Stands in for Avahi. The interface needs its link-local address first.
#[cfg(target_os = "linux")]
fn announce_on_ap(
    iface: String,
    cp: &CpConfig,
    airplay: &crate::wired::Airplay,
    carplay: bool,
) -> Arc<std::sync::Mutex<Vec<livi_mdns::responder::Responder>>> {
    const POLL: Duration = Duration::from_secs(2);
    let held = Arc::new(std::sync::Mutex::new(Vec::new()));
    let weak = Arc::downgrade(&held);
    let (cp, airplay) = (cp.clone(), airplay.clone());
    tokio::spawn(async move {
        let mut told = false;
        while let Some(held) = weak.upgrade() {
            if let Some(address) =
                livi_helper_stack::net::wlan_link_local(&iface).and_then(|a| a.parse().ok())
            {
                *held.lock().unwrap() = crate::wired::announce(
                    crate::wired::Wire::Iface(&iface),
                    address,
                    &cp,
                    &airplay,
                    carplay,
                );
                return;
            }
            if !told {
                println!(
                    "[helper] {iface} has no link-local address yet, CarPlay is announced once it has"
                );
                told = true;
            }
            drop(held);
            tokio::time::sleep(POLL).await;
        }
    });
    held
}

#[cfg(target_os = "android")]
type LinkNet = Arc<std::sync::Mutex<Option<livi_link_host::usb_net::UsbNet>>>;

#[cfg(target_os = "android")]
async fn announce_on_link(
    link: Arc<LinkPresence>,
    net: LinkNet,
    cp: livi_helper_stack::bringup::CpConfig,
    airplay: crate::wired::Airplay,
    carplay: bool,
) {
    use livi_mdns::responder::Responder;
    use livi_mdns::service::Host;

    let mut held: Option<(u32, Vec<Responder>)> = None;
    loop {
        let on = link
            .is_present()
            .then(|| {
                let net = net.lock().unwrap();
                let bridge = &net.as_ref()?.bridge;
                Some((bridge.scope, bridge.address))
            })
            .flatten();
        if held.as_ref().map(|(scope, _)| *scope) != on.map(|(scope, _)| scope) {
            held = on.map(|(scope, address)| {
                let wire = crate::wired::Wire::Link(scope);
                let mut said = crate::wired::announce(wire, address, &cp, &airplay, carplay);
                let page = Host::new(crate::web::NAME, livi_link_host::link::ipv4, address);
                match Responder::on_link(scope, page) {
                    Ok(page) => said.push(page),
                    Err(e) => eprintln!("[mdns] {}.local not announced: {e}", crate::web::NAME),
                }
                (scope, said)
            });
        }
        tokio::time::sleep(LINK_ANNOUNCE_CHECK).await;
    }
}

#[cfg_attr(not(target_os = "android"), allow(unused_variables))]
fn watch_link(host: &Host, #[cfg(target_os = "android")] held: &LinkNet) -> Arc<LinkPresence> {
    let link = LinkPresence::new();
    #[cfg(target_os = "android")]
    let (net, attached) = (host.net.clone(), held.clone());
    let presence = link.clone();
    tokio::spawn(livi_link_host::run(move |on, _serial| {
        presence.set_on_bus(on);
        #[cfg(target_os = "android")]
        attach_net(on, &net, &attached);
    }));
    link
}

#[cfg(target_os = "android")]
fn attach_net(on: bool, net: &Option<Arc<livi_netstack::host::Host>>, held: &LinkNet) {
    if !on {
        held.lock().unwrap().take();
        return;
    }
    let Some(net) = net.clone() else {
        eprintln!("[link] no network stack for the LIVI Link");
        return;
    };
    let held = held.clone();
    tokio::task::spawn_blocking(move || match livi_link_host::usb_net::attach(&net) {
        Ok(attached) => *held.lock().unwrap() = Some(attached),
        Err(e) => eprintln!("[link] {e}"),
    });
}

fn radios(
    start: &HelperStart,
    host: &Host,
    pairing: livi_helper_stack::pairing::Pairing,
    network: watch::Receiver<bool>,
) -> crate::dongle::Radios {
    let s = &start.settings;
    let channel = if s.channel == 0 {
        crate::DEFAULT_CHANNEL
    } else {
        s.channel
    };
    crate::dongle::Radios {
        name: crate::or(&s.car_name, crate::DEFAULT_NAME),
        passphrase: s.passphrase.clone(),
        channel: livi_wifi::Channel::of_number(channel),
        port: livi_aa::consts::TCP_PORT,
        carplay: s.wireless_carplay,
        android_auto: s.wireless_android_auto,
        module: s.bt_adapter == livi_core_proto::helper::MODULE,
        wifi: crate::or(&s.wifi_iface, "wlan0"),
        sockets: host.sockets.clone(),
        keys: host.bt_keys.clone(),
        pairing,
        network,
    }
}

fn serve_shared(
    path: &std::path::Path,
    bluetooth: Option<livi_helper_stack::shared_sock::Bluetooth>,
    dongle_ap: bool,
    pairing: livi_helper_stack::pairing::Pairing,
) {
    let deps = livi_helper_stack::shared_sock::SharedSockDeps {
        adapter: String::new(),
        wifi_iface: String::new(),
        events: pairing.events(),
        set_playback_status: Box::new(|_| {}),
        set_track: Box::new(|_| {}),
        deauth_dongle: dongle_ap.then_some(livi_link_host::ap::deauth as fn() -> Option<usize>),
        bluetooth,
        pairing,
    };
    let path = path.to_path_buf();
    tokio::spawn(async move {
        if let Err(e) = livi_helper_stack::shared_sock::serve(&path, None, deps).await {
            eprintln!("[helper] shared socket ended: {e}");
        }
    });
}

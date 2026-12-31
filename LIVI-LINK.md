# LIVI Link

A CarPlay dongle, reflashed into a network accessory for LIVI's native CarPlay and Android Auto
stacks. It is supported on Linux, Android, macOS and iOS, and can provide:

- **MFi authentication** over the network
- **A Wi-Fi access point**
- **Bluetooth** as a vhci on Linux and to LIVI's own Bluetooth stack on Android, macOS and iOS

Each one is enabled separately in the settings. While the dongle is not selected in the settings,
LIVI turns its access point temporarily off to keep interference low.

The second USB port of `imx6ul` dongles takes a phone for wired CarPlay and Android Auto.

## Firmware

The provisioning tool probes for the required firmware.

| Firmware                  | SoC             | Architecture | Wi-Fi / Bluetooth | Wi-Fi                       | PHY rate   | Kernel |
| ------------------------- | --------------- | ------------ | ----------------- | --------------------------- | ---------- | ------ |
| `imx6ul_iw416`            | NXP i.MX6UL     | ARMv7        | NXP IW416         | Wi-Fi 4, 1x1, 5 GHz, 40 MHz | 150 Mbit/s | 7.4    |
| `imx6ul_88w8987`          | NXP i.MX6UL     | ARMv7        | NXP 88W8987       | Wi-Fi 5, 1x1, 5 GHz, 80 MHz | 433 Mbit/s | 7.4    |
| `imx6ul_rtl8822cs`        | NXP i.MX6UL     | ARMv7        | RTL8822CS         | Wi-Fi 5, 2x2, 5 GHz, 80 MHz | 867 Mbit/s | 7.4    |
| `imx6ul_rtl8822bs`[^nobt] | NXP i.MX6UL     | ARMv7        | RTL8822BS         | Wi-Fi 5, 2x2, 5 GHz, 80 MHz | 867 Mbit/s | 7.4    |
| `imx6ul_bcm4354`[^nobt]   | NXP i.MX6UL     | ARMv7        | BCM4354           | Wi-Fi 5, 2x2, 5 GHz, 80 MHz | 867 Mbit/s | 7.4    |
| `v821b_aic8800d80`        | Allwinner V821B | RISC-V 32    | AIC8800D80        | Wi-Fi 6, 1x1, 5 GHz, 80 MHz | 600 Mbit/s | 7.4    |
| `ax520_aic8800d80`        | Axera AX520CE   | ARMv7        | AIC8800D80        | Wi-Fi 6, 1x1, 5 GHz, 80 MHz | 600 Mbit/s | 7.4    |
| `x1600_aic8800d80`        | Ingenic X1600   | MIPS32       | AIC8800D80        | Wi-Fi 6, 1x1, 5 GHz, 80 MHz | 600 Mbit/s | 7.4    |

[^nobt]: Wi-Fi only, the module's Bluetooth is not supported yet.

## Setup

Flashing a dongle is at your own risk. If something goes wrong, open an [issue](https://github.com/f-io/LIVI/issues).

Download `livi-link-provision` for your platform from the [firmware page](https://livi.f-io.dev/firmware/), then with the dongle plugged in (with some dongles you also need to be on their Wi-Fi):

```bash
chmod +x livi-link-provision
./livi-link-provision
```

If it reports `permission denied` on Linux, run it as root and keep your home folder for the backups:

```bash
sudo env HOME="$HOME" ./livi-link-provision
```

macOS quarantines downloads, so run this first:

```bash
xattr -d com.apple.quarantine livi-link-provision
```

A backup is taken before anything is written and saved to
`~/Library/Application Support/LIVI/backup/dongle-backup/` on macOS, or
`~/.local/share/LIVI/dongle-backup/` on Linux.

Some i.MX6UL with older kernels offer no network over USB on their vendor firmware. The tool notices that after the replug and asks you to join the dongle's Wi-Fi instead (default password).

## Web interface

<http://livi-link.local/>, or <http://10.10.10.1/> over USB or Wi-Fi.

<p align="center">
  <img src="docs/media/livi-link/LL.png" width="600" alt="LIVI Link web interface" />
</p>

## Wi-Fi

A freshly flashed dongle starts its access point as `LIVI-Link` with the password `livilink`.

When it first connects to LIVI, LIVI sets a unique random password like `abcd-efgh-jkmn-pqrs` on the dongle. The dongle stores it and keeps it, also when LIVI is not running. You can change it at any time in LIVI's settings.

This hardens the dongle against access by anyone who knows the default password. Under normal circumstances no one needs to enter this password by hand, as it is part of the automated session setup of carplay and android auto.

## Updating

Under **Firmware**, **Check** looks for a newer version and **Update** installs it. With **Nightly** on it checks the nightly builds instead of the latest release. Do not unplug the dongle while it writes. Some dongles restarts twice when an update brings a new kernel.

The [firmware page](https://livi.f-io.dev/firmware/) has every firmware file, so you can also upload one by hand.

## LED

If the dongle has an LED, Wi-Fi uses the status LED and Bluetooth is blue.

| State                      | LED                    |
| -------------------------- | ---------------------- |
| Waiting for a Wi-Fi client | status LED blinks      |
| Wi-Fi client connected     | status LED on          |
| Bluetooth paging           | blue blinks            |
| Bluetooth connected        | blue on                |
| Writing firmware           | red and blue alternate |

## Getting back to stock

With the `v821b_aic8800d80` or `ax520_aic8800d80` firmware, upload the backup the install made
(`v821b_stock_<date>.lfwb` or `ax520_stock_<date>.lfwb`) on the web interface
under **Firmware**. The dongle writes it and reboots into its original firmware.

With an `imx6ul_…` firmware, run the provisioning tool on the computer
that did the install and pick **back to the vendor firmware**. It takes the backup, writes it back from the rescue system and restarts into the original firmware.

## If something goes wrong

If the dongle does not come up on USB or Wi-Fi, give it 30 seconds, then replug it. A dongle whose system does not come up on first boot stays in a rescue system after the next restart.

The rescue system is reachable over USB at `telnet 10.10.10.1` or `nc 10.10.10.1 23`. It can take up to 15 s until the dongle is reachable via USB NCM.

On the LIVI Link firmware the shell is off by default. To turn it on, set `"bindShell": true` in LIVI's `config.json`. LIVI switches it on when the dongle connects. It is off again after every restart of the dongle until LIVI turns it on. The logs are under `/tmp` on the dongle.

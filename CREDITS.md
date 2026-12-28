# Credits

As always, this is not the effort of a single person. Many thanks to everyone who
has contributed, tested, reported issues, and provided feedback,
especially to those who initially explored and experimented with these concepts.

This project was inspired by and informed through various open-source projects,
experiments, and community efforts in the CarPlay / Android Auto ecosystem.

The following projects were valuable references, inspiration, or learning resources
during development.

### Inspiration & Prior Art

- **BertoldVdb/WACResearch** - Bertold Van den Bergh
- **f1xpl/aasdk** - Michal Szwaj
- Various reverse-engineering projects, websites, and community write-ups

This list is likely incomplete, many thanks to everyone whose work contributed,
directly or indirectly.

## Third-Party Components

This application bundles the following third-party components.

### Slint

The user interface is built with **Slint**.

Slint is used under the **GNU General Public License, version 3**.

https://slint.dev/

### Smithay

This application bundles smithay.

Smithay is licensed under the **MIT License**.

https://github.com/Smithay/smithay

### GStreamer

This application bundles parts of the **GStreamer multimedia framework**.

GStreamer is licensed under the **GNU Lesser General Public License (LGPL), version 2.1 or later**.
The license text is included in the `assets/gstreamer/LICENSES` directory.

https://gstreamer.freedesktop.org/

### nusb

This application bundles **nusb** (compiled into the `livi-helperd` binary, which talks to phones over USB).

nusb is dual-licensed under the **MIT OR Apache-2.0** license.

https://github.com/kevinmehall/nusb

### Little CMS

This application bundles **Little CMS** (compiled into the `livi-core` binary on Linux, which reads ICC color profiles with it).

Little CMS is licensed under the **MIT License**, Copyright Marti Maria Saguer.

https://www.littlecms.com/

### Eclipse KUKSA protocol definitions

This application bundles the **kuksa.val.v2** protobuf definitions of Eclipse KUKSA (compiled into `livi-core`, which talks to the KUKSA Databroker).

They are licensed under the **Apache License 2.0**, Copyright Contributors to the Eclipse Foundation.

https://github.com/eclipse-kuksa/kuksa-proto

### iso-codes

This application bundles a list of region codes (`native/crates/livi-core/src/radio/regions.txt`, compiled into `livi-core`), taken from the ISO 3166-2 data of the Debian iso-codes project, shortened and extended by a few German abbreviations.

iso-codes is licensed under the **GNU Lesser General Public License 2.1 or later (LGPL-2.1-or-later)**.

https://salsa.debian.org/iso-codes-team/iso-codes

### COVESA Vehicle Signal Specification

This application bundles the **Vehicle Signal Specification 6.1** catalogue of COVESA (`native/crates/livi-core-proto/vss/vss-6.1.json`, compiled into `livi-core`), taken unchanged from the official release.

It is licensed under the **Mozilla Public License 2.0 (MPL-2.0)**, Copyright COVESA.

https://github.com/COVESA/vehicle_signal_specification

### Roboto

This application bundles the **Roboto** font.

Roboto is licensed under the **SIL Open Font License 1.1 (OFL-1.1)**.

https://github.com/googlefonts/roboto

### Material Icons

This application bundles icons from Google's **Material Icons**.

Material Icons are licensed under the **Apache License 2.0**.

https://github.com/google/material-design-icons

### Raontech DAB stick register sequences

The chip register sequences in `livi-raon` (the "DAB USB Dongle", USB 16C0:05DC) come from **omri-usb** by IRT GmbH, as ported to Rust in **dabstick**.

Both are licensed under the **GNU Lesser General Public License, version 2.1 or later** and are used here under the GPL, as section 3 of that license allows.

https://github.com/hradio/omri-usb
https://github.com/Delorean12DMC/dabstick

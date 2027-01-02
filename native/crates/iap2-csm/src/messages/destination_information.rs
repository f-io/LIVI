// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use crate::{csm_group, csm_message};

csm_message! {
    pub struct StartDestinationInformation = 0x10DA {
        0 => source_name: [flag],
    }
}

csm_group! {
    pub struct Coordinate {
        0 => latitude: [i32],
        1 => longitude: [i32],
    }
}

impl Coordinate {
    pub fn degrees(&self) -> (f64, f64) {
        let of = |fixed: i32| f64::from(fixed) / f64::from(1 << 22);
        (of(self.latitude), of(self.longitude))
    }
}

csm_message! {
    pub struct DestinationInformation = 0x10DB {
        0 => identifier: [str],
        1 => display_name: [opt str],
        2 => center: [group Coordinate],
        3 => address: [str],
        4 => entry_points: [rep group Coordinate],
        5 => threshold_m: [u32],
        6 => locale: [str],
        7 => source_name: [opt str],
    }
}

csm_message! {
    pub struct StopDestinationInformation = 0x10DC {}
}

csm_group! {
    pub struct DestinationParametersUsed {
        2 => center: [flag],
        3 => address: [flag],
        4 => entry_point: [flag],
    }
}

csm_message! {
    pub struct DestinationInformationStatus = 0x10DD {
        0 => identifier: [str],
        1 => failed: [flag],
        2 => used: [opt group DestinationParametersUsed],
    }
}

// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

const MODULES: [(&str, &str, &str); 5] = [
    ("0x9159", "i.MX6ULL + IW416", "imx6ul_iw416"),
    ("0x9149", "i.MX6ULL + 88W8987", "imx6ul_88w8987"),
    ("0xc822", "i.MX6ULL + RTL8822CS", "imx6ul_rtl8822cs"),
    ("0xb822", "i.MX6ULL + RTL8822BS", "imx6ul_rtl8822bs"),
    ("0x4354", "i.MX6ULL + BCM4354", "imx6ul_bcm4354"),
];

pub fn module() -> (&'static str, &'static str) {
    module_of(&crate::sdio_ids())
}

fn module_of(ids: &[String]) -> (&'static str, &'static str) {
    MODULES
        .iter()
        .find(|(id, ..)| ids.iter().any(|found| found.trim() == *id))
        .map_or(
            ("i.MX6ULL + unknown Wi-Fi module", "imx6ul_iw416"),
            |&(_, model, target)| (model, target),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| format!("{id}\n")).collect()
    }

    #[test]
    fn the_module_picks_the_target() {
        assert_eq!(module_of(&ids(&["0x9159"])).1, "imx6ul_iw416");
        assert_eq!(
            module_of(&ids(&["0x9149"])),
            ("i.MX6ULL + 88W8987", "imx6ul_88w8987")
        );
        assert_eq!(
            module_of(&ids(&["0xc822"])),
            ("i.MX6ULL + RTL8822CS", "imx6ul_rtl8822cs")
        );
        assert_eq!(
            module_of(&ids(&["0xb822"])),
            ("i.MX6ULL + RTL8822BS", "imx6ul_rtl8822bs")
        );
        assert_eq!(
            module_of(&ids(&["0x4354"])),
            ("i.MX6ULL + BCM4354", "imx6ul_bcm4354")
        );
    }

    #[test]
    fn an_unknown_module_stays_on_the_iw416_build() {
        assert_eq!(
            module_of(&ids(&["0x4330"])),
            ("i.MX6ULL + unknown Wi-Fi module", "imx6ul_iw416")
        );
        assert_eq!(module_of(&[]).1, "imx6ul_iw416");
    }
}

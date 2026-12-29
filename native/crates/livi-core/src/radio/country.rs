// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

const FIRST_ECC: u8 = 0xe0;
const COUNTRIES: [&str; 5] = [
    "DE DZ AD IL IT BE RU PS AL AT HU MT DE ES EG",
    "GR CY SM CH JO FI LU BG DK GI IQ GB LY RO FR",
    "MA CZ PL VA SK SY TN PT LI IS MC LT RS ES NO",
    "ME IE TR -- TJ -- -- NL LV LB AZ HR KZ SE BY",
    "MD EE -- -- -- UA XK PT SI AM UZ GE -- TM BA",
];

#[cfg(feature = "net")]
const REGIONS: &str = include_str!("regions.txt");

fn named(row: &str, digit: u16) -> Option<&str> {
    let name = row.split(' ').nth(usize::from(digit).checked_sub(1)?)?;
    (name != "--").then_some(name)
}

#[cfg(feature = "net")]
pub fn iso(code: &str) -> Option<&'static str> {
    let code = u16::from_str_radix(code, 16).ok()?;
    let row = (code as u8).checked_sub(FIRST_ECC)?;
    named(COUNTRIES.get(usize::from(row))?, code >> 8)
}

#[cfg(feature = "net")]
pub fn spelled_out(label: &str, country: &str) -> Option<(String, &'static str)> {
    let region = |word: &str| {
        REGIONS.lines().find_map(|line| {
            let (code, name) = line.strip_prefix(country)?.trim_start().split_once(' ')?;
            (code == word).then_some(name)
        })
    };
    let mut last = None;
    let full: Vec<&str> = label
        .split_whitespace()
        .map(|w| region(w).inspect(|r| last = Some(*r)).unwrap_or(w))
        .collect();
    Some((full.join(" "), last?))
}

pub fn ecc(country: &str, digit: u16) -> Option<u8> {
    let row = COUNTRIES
        .iter()
        .position(|row| named(row, digit).is_some_and(|name| name.eq_ignore_ascii_case(country)))?;
    Some(FIRST_ECC + row as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "net")]
    #[test]
    fn the_country_comes_from_the_signal() {
        assert_eq!(iso("de0"), Some("DE"));
        assert_eq!(iso("1e0"), Some("DE"));
        assert_eq!(iso("8e3"), Some("NL"));
        assert_eq!(iso("ce1"), Some("GB"));
        assert_eq!(iso("4e3"), None);
        assert_eq!(iso("1f0"), None);
    }

    #[cfg(feature = "net")]
    #[test]
    fn region_codes_are_spelled_out_in_their_own_country() {
        assert_eq!(
            spelled_out("ROCK ANTENNE HH", "DE"),
            Some(("ROCK ANTENNE Hamburg".into(), "Hamburg"))
        );
        assert_eq!(
            spelled_out("Radio MI", "IT"),
            Some(("Radio Milano".into(), "Milano"))
        );
        assert_eq!(
            spelled_out("Radio NRW", "DE"),
            Some(("Radio Nordrhein-Westfalen".into(), "Nordrhein-Westfalen"))
        );
        assert_eq!(spelled_out("ROCK ANTENNE HH", "IT"), None);
        assert_eq!(spelled_out("Hh FM", "DE"), None);
        assert_eq!(spelled_out("NDR 2", "DE"), None);
        assert_eq!(spelled_out("Radio FM TV", "IT"), None);
    }

    #[test]
    fn the_own_country_completes_only_its_own_stations() {
        assert_eq!(ecc("DE", 0xd), Some(0xe0));
        assert_eq!(ecc("de", 0x1), Some(0xe0));
        assert_eq!(ecc("GB", 0xc), Some(0xe1));
        assert_eq!(ecc("DE", 0x9), None);
        assert_eq!(ecc("DE", 0x0), None);
        assert_eq!(ecc("", 0xd), None);
    }
}

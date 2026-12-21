// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Status {
    pub model: String,
    pub target: String,
    pub version: String,
    pub build: String,
}

pub fn status(host: &str) -> Option<Status> {
    crate::http()
        .get(&format!("http://{host}/api/status"))
        .config()
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .call()
        .ok()?
        .body_mut()
        .read_json()
        .ok()
}

pub fn bundle(target: &str) -> Option<&'static [u8]> {
    let bytes = match target {
        "v821b_aic8800d80" => super::riscv::v821b::V821B_LFWB,
        "ax520_aic8800d80" => super::arm::ax520::AX520_LFWB,
        "imx6ul_iw416" => super::arm::imx6ul::IMX6UL_LFWB,
        "imx6ul_88w8987" => super::arm::imx6ul::IMX6UL_88W8987_LFWB,
        "imx6ul_rtl8822cs" => super::arm::imx6ul::IMX6UL_RTL8822CS_LFWB,
        "imx6ul_rtl8822bs" => super::arm::imx6ul::IMX6UL_RTL8822BS_LFWB,
        "imx6ul_bcm4354" => super::arm::imx6ul::IMX6UL_BCM4354_LFWB,
        "x1600_aic8800d80" => super::mips::x1600::X1600_LFWB,
        _ => return None,
    };
    (!bytes.is_empty()).then_some(bytes)
}

pub fn update(host: &str, bundle: &[u8]) -> Result<String, String> {
    let mut reply = crate::http()
        .post(&format!("http://{host}/api/flash"))
        .header("Content-Type", "application/octet-stream")
        .config()
        .timeout_global(Some(Duration::from_secs(900)))
        .http_status_as_error(false)
        .build()
        .send(bundle)
        .map_err(|e| format!("upload: {e}"))?;
    let body = reply
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("reply: {e}"))?;
    answer(&body)
}

pub fn refused(error: &str) -> Option<u8> {
    error
        .strip_prefix("image type ")?
        .split_once(" is not for this dongle")?
        .0
        .parse()
        .ok()
}

pub fn cut_off(error: &str) -> bool {
    error.starts_with("upload: ")
}

pub fn without(bundle: &[u8], typ: u8) -> Result<Vec<u8>, String> {
    let images = super::lfwb::unpack(bundle)?;
    let rest: Vec<(u8, &[u8])> = images.into_iter().filter(|(t, _)| *t != typ).collect();
    if rest.is_empty() {
        return Err(format!("the bundle holds nothing but image type {typ}"));
    }
    Ok(super::lfwb::pack(&rest))
}

fn answer(body: &str) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|_| format!("the dongle answered {body:?}"))?;
    let text = |key: &str| {
        json.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    if json.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(text("message"))
    } else {
        Err(text("error"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_web_api_answer_is_a_message_or_an_error() {
        assert_eq!(
            answer(r#"{"ok":true,"message":"mtdblock3 written, rebooting"}"#).unwrap(),
            "mtdblock3 written, rebooting"
        );
        assert_eq!(
            answer(r#"{"ok":false,"error":"bundle magic mismatch"}"#).unwrap_err(),
            "bundle magic mismatch"
        );
        assert!(answer("not found").is_err());
    }

    #[test]
    fn a_refused_image_type_is_read_from_the_error() {
        assert_eq!(
            refused("image type 2 is not for this dongle, nothing written"),
            Some(2)
        );
        assert_eq!(refused("image type 12 is not for this dongle"), Some(12));
        assert_eq!(refused("bundle magic mismatch"), None);
    }

    #[test]
    fn an_upload_the_dongle_hangs_up_on_is_told_from_its_answers() {
        assert!(cut_off("upload: io: Broken pipe (os error 32)"));
        assert!(!cut_off("bundle magic mismatch"));
        assert!(!cut_off(
            "image type 2 is not for this dongle, nothing written"
        ));
    }

    #[test]
    fn the_rest_of_a_bundle_goes_without_the_refused_type() {
        let bundle =
            crate::dongle::lfwb::pack(&[(2, b"kernel".as_slice()), (3, b"hsqs-rootfs".as_slice())]);
        let rest = without(&bundle, 2).unwrap();
        assert_eq!(
            crate::dongle::lfwb::unpack(&rest).unwrap(),
            vec![(3, b"hsqs-rootfs".as_slice())]
        );
        let only = crate::dongle::lfwb::pack(&[(2, b"kernel".as_slice())]);
        assert!(without(&only, 2).is_err());
    }

    #[test]
    fn only_known_targets_have_a_bundle() {
        assert!(bundle("some_other_board").is_none());
        assert!(bundle("").is_none());
    }
}

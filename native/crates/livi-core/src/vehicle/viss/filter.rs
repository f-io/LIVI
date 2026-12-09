// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::Duration;

use serde_json::Value;

use super::Fail;

pub const SUPPORTED: [&str; 3] = ["paths", "timebased", "change"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trigger {
    Every(Duration),
    Change { op: Op, diff: f64 },
}

#[derive(Debug, Default, PartialEq)]
pub struct Filters {
    pub paths: Option<Vec<String>>,
    pub trigger: Option<Trigger>,
}

fn bad(why: &str) -> Fail {
    Fail::bad_request(why)
}

fn text(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

fn one(f: &Value, into: &mut Filters) -> Result<(), Fail> {
    let variant = text(f.get("variant").or_else(|| f.get("type")))
        .ok_or_else(|| bad("Missing or invalid filter"))?;
    let parameter = f
        .get("parameter")
        .ok_or_else(|| bad("Missing or invalid filter"))?;
    match variant {
        "paths" if into.paths.is_none() => {
            let paths = match parameter {
                Value::String(p) => vec![p.clone()],
                Value::Array(items) => items
                    .iter()
                    .map(|p| p.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>()
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| bad("Missing or invalid filter"))?,
                _ => return Err(bad("Missing or invalid filter")),
            };
            into.paths = Some(paths);
        }
        "timebased" if into.trigger.is_none() => {
            let ms = text(parameter.get("period"))
                .and_then(|p| p.parse::<u64>().ok())
                .filter(|ms| *ms > 0)
                .ok_or_else(|| bad("Missing or invalid filter"))?;
            into.trigger = Some(Trigger::Every(Duration::from_millis(ms)));
        }
        "change" if into.trigger.is_none() => {
            let op = match text(parameter.get("logic-op")) {
                Some("eq") => Op::Eq,
                Some("ne") => Op::Ne,
                Some("gt") => Op::Gt,
                Some("gte") => Op::Gte,
                Some("lt") => Op::Lt,
                Some("lte") => Op::Lte,
                _ => return Err(bad("Missing or invalid filter")),
            };
            let diff = text(parameter.get("diff"))
                .and_then(|d| d.parse::<f64>().ok())
                .filter(|d| d.is_finite())
                .ok_or_else(|| bad("Missing or invalid filter"))?;
            into.trigger = Some(Trigger::Change { op, diff });
        }
        "paths" | "timebased" | "change" => return Err(bad("Incorrect filter")),
        _ => return Err(Fail::unavailable("Unsupported feature")),
    }
    Ok(())
}

pub fn parse(filter: Option<&Value>) -> Result<Filters, Fail> {
    let mut filters = Filters::default();
    match filter {
        None => {}
        Some(Value::String(raw)) => {
            let parsed: Value =
                serde_json::from_str(raw).map_err(|_| bad("Missing or invalid filter"))?;
            return parse(Some(&parsed));
        }
        Some(Value::Array(items)) if items.len() <= 2 => {
            for f in items {
                one(f, &mut filters)?;
            }
        }
        Some(f @ Value::Object(_)) => one(f, &mut filters)?,
        Some(_) => return Err(bad("Missing or invalid filter")),
    }
    Ok(filters)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_bool().map(|b| f64::from(u8::from(b))))
}

pub fn fires(op: Op, diff: f64, last: Option<&Value>, now: Option<&Value>) -> bool {
    match (last.and_then(number), now.and_then(number)) {
        (Some(last), Some(now)) => {
            let d = now - last;
            match op {
                Op::Eq => d == diff,
                Op::Ne => d != diff,
                Op::Gt => d > diff,
                Op::Gte => d >= diff,
                Op::Lt => d < diff,
                Op::Lte => d <= diff,
            }
        }
        _ => match op {
            Op::Ne => last != now,
            Op::Eq => last == now,
            _ => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn filters_parse_as_viss_writes_them() {
        let f = parse(Some(&json!([
            { "variant": "paths", "parameter": ["Latitude", "Longitude"] },
            { "variant": "timebased", "parameter": { "period": "3000" } }
        ])))
        .unwrap();
        assert_eq!(f.paths.unwrap(), ["Latitude", "Longitude"]);
        assert_eq!(f.trigger, Some(Trigger::Every(Duration::from_secs(3))));
        let raw = json!(r#"{"variant":"change","parameter":{"logic-op":"gt","diff":"10"}}"#);
        assert_eq!(
            parse(Some(&raw)).unwrap().trigger,
            Some(Trigger::Change {
                op: Op::Gt,
                diff: 10.0
            })
        );
        assert_eq!(
            parse(Some(&json!({ "variant": "history", "parameter": "P2D" })))
                .unwrap_err()
                .number,
            404
        );
        assert_eq!(
            parse(Some(
                &json!({ "variant": "timebased", "parameter": { "period": "0" } })
            ))
            .unwrap_err()
            .number,
            400
        );
    }

    #[test]
    fn a_change_fires_as_the_operator_says() {
        assert!(fires(Op::Gt, 10.0, Some(&json!(50)), Some(&json!(61))));
        assert!(!fires(Op::Gt, 10.0, Some(&json!(50)), Some(&json!(60))));
        assert!(fires(Op::Gt, 0.0, Some(&json!(false)), Some(&json!(true))));
        assert!(!fires(Op::Gt, 0.0, Some(&json!(true)), Some(&json!(false))));
        assert!(fires(
            Op::Ne,
            0.0,
            Some(&json!("DAY")),
            Some(&json!("NIGHT"))
        ));
        assert!(!fires(
            Op::Ne,
            0.0,
            Some(&json!("DAY")),
            Some(&json!("DAY"))
        ));
        assert!(fires(Op::Ne, 0.0, None, Some(&json!(1))));
    }
}

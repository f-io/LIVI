// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;

use serde_json::{Map, Value};

const SPECS: [&str; 2] = ["vss/vss-6.1.json", "vss/livi-overlay.json"];

struct Leaf {
    kind: String,
    datatype: String,
    unit: Option<String>,
    allowed: Vec<String>,
    enums: Vec<(String, i64)>,
    min: Option<f64>,
    max: Option<f64>,
}

fn leaves(prefix: &str, node: &Map<String, Value>, out: &mut BTreeMap<String, Leaf>, spec: &str) {
    for (name, child) in node {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let child = child.as_object().expect("a VSS node is an object");
        if let Some(children) = child.get("children").and_then(Value::as_object) {
            leaves(&path, children, out, spec);
            continue;
        }
        let text = |key: &str| child.get(key).and_then(Value::as_str).map(str::to_string);
        let leaf = Leaf {
            kind: text("type").expect("a leaf has a type"),
            datatype: text("datatype").expect("a leaf has a datatype"),
            unit: text("unit"),
            allowed: child
                .get("allowed")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            enums: {
                let mut enums: Vec<(String, i64)> = child
                    .get("enum")
                    .and_then(Value::as_object)
                    .map(|e| {
                        e.iter()
                            .map(|(name, v)| {
                                (
                                    name.clone(),
                                    v.as_i64().expect("an enum value is a whole number"),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                enums.sort_by_key(|(_, v)| *v);
                enums
            },
            min: child.get("min").and_then(Value::as_f64),
            max: child.get("max").and_then(Value::as_f64),
        };
        assert!(
            out.insert(path.clone(), leaf).is_none(),
            "{spec} defines {path} again"
        );
    }
}

fn variant(datatype: &str) -> (&'static str, bool) {
    let (base, array) = match datatype.strip_suffix("[]") {
        Some(base) => (base, true),
        None => (datatype, false),
    };
    let name = match base {
        "boolean" => "Boolean",
        "string" => "String",
        "float" => "Float",
        "double" => "Double",
        "int8" => "Int8",
        "int16" => "Int16",
        "int32" => "Int32",
        "int64" => "Int64",
        "uint8" => "Uint8",
        "uint16" => "Uint16",
        "uint32" => "Uint32",
        "uint64" => "Uint64",
        other => panic!("unknown VSS datatype {other}"),
    };
    (name, array)
}

fn kind(kind: &str) -> &'static str {
    match kind {
        "sensor" => "Sensor",
        "actuator" => "Actuator",
        "attribute" => "Attribute",
        other => panic!("unknown VSS type {other}"),
    }
}

fn number(v: Option<f64>) -> String {
    v.map_or("None".into(), |v| format!("Some({v:?})"))
}

fn modules(paths: &[&String]) -> String {
    #[derive(Default)]
    struct Tree {
        consts: Vec<(String, String)>,
        mods: BTreeMap<String, Tree>,
    }
    let mut root = Tree::default();
    for path in paths {
        let segments: Vec<&str> = path.split('.').skip(1).collect();
        let (leaf, branches) = segments.split_last().expect("a path below Vehicle");
        let mut at = &mut root;
        for b in branches {
            at = at.mods.entry((*b).to_string()).or_default();
        }
        at.consts.push(((*leaf).to_string(), (*path).clone()));
    }
    fn emit(tree: &Tree, out: &mut String) {
        for (name, path) in &tree.consts {
            writeln!(out, "pub const {name}: &str = {path:?};").unwrap();
        }
        for (name, sub) in &tree.mods {
            writeln!(out, "pub mod {name} {{").unwrap();
            emit(sub, out);
            out.push_str("}\n");
        }
    }
    let mut out = String::new();
    emit(&root, &mut out);
    out
}

fn main() {
    let mut all = BTreeMap::new();
    for spec in SPECS {
        println!("cargo:rerun-if-changed={spec}");
        let text = std::fs::read_to_string(spec).expect("the VSS spec is readable");
        let tree: Map<String, Value> = serde_json::from_str(&text).expect("the VSS spec is JSON");
        leaves("", &tree, &mut all, spec);
    }
    let mut table = String::from("pub static SIGNALS: [Signal; ");
    writeln!(table, "{}] = [", all.len()).unwrap();
    for (path, leaf) in &all {
        let (datatype, array) = variant(&leaf.datatype);
        writeln!(
            table,
            "Signal {{ path: {path:?}, kind: Kind::{}, datatype: Datatype::{datatype}, array: {array}, unit: {:?}, allowed: &{:?}, enums: &{:?}, min: {}, max: {} }},",
            kind(&leaf.kind),
            leaf.unit,
            leaf.allowed,
            leaf.enums,
            number(leaf.min),
            number(leaf.max),
        )
        .unwrap();
    }
    table.push_str("];\n");
    let paths: Vec<&String> = all.keys().collect();
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("vss_table.rs"), table).expect("OUT_DIR is writable");
    std::fs::write(out.join("vss_paths.rs"), modules(&paths)).expect("OUT_DIR is writable");
}

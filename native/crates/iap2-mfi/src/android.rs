// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crate::linux::{node, open_bus};

const READY: &str = "LIVI_I2C_READY";

fn script(buses: &[u32]) -> String {
    let nodes: Vec<String> = buses.iter().map(|b| node(*b)).collect();
    format!(
        "set --; for n in {}; do m=$(stat -c %a $n) && chmod o+rw $n && set -- \"$@\" $m $n; done; \
         echo {READY}; read x; while [ $# -gt 1 ]; do chmod $1 $2; shift 2; done",
        nodes.join(" ")
    )
}

pub fn open_through_root(buses: &[u32]) -> Vec<(u32, File)> {
    let mut su = match Command::new("su")
        .args(["-c", &script(buses)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(su) => su,
        Err(e) => {
            println!("[mfi] no root for the denied I2C buses: {e}");
            return Vec::new();
        }
    };
    let mut first = String::new();
    let ready = su
        .stdout
        .take()
        .is_some_and(|out| BufReader::new(out).read_line(&mut first).is_ok())
        && first.trim() == READY;
    let opened = if ready {
        buses
            .iter()
            .filter_map(|&bus| match open_bus(bus) {
                Ok(file) => Some((bus, file)),
                Err(e) => {
                    println!("[mfi] {} stays closed with root: {e}", node(bus));
                    None
                }
            })
            .collect()
    } else {
        println!("[mfi] root was refused for the denied I2C buses");
        Vec::new()
    };
    drop(su.stdin.take());
    let _ = su.wait();
    opened
}

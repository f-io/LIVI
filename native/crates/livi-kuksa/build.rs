// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

fn main() {
    println!("cargo:rerun-if-changed=proto");
    let fds =
        protox::compile(["kuksa/val/v2/val.proto"], ["proto"]).expect("the kuksa protos compile");
    tonic_prost_build::configure()
        .build_server(false)
        .build_transport(false)
        .compile_fds(fds)
        .expect("tonic generates the kuksa client");
}

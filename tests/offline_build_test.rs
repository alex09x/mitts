/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `--offline` and `--frozen`: a build with a lock file takes nothing from the network either.

use std::fs;
use std::process::Command;

#[test]
fn a_crate_that_is_not_there_is_not_downloaded() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
    let package = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let manifest = format!("{package}[dependencies]\nitoa = \"=1.0.11\"\n");
    fs::write(app.join("Cargo.toml"), manifest).unwrap();
    let lock = "version = 4\n\n\
                [[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"itoa\",\n]\n\n\
                [[package]]\nname = \"itoa\"\nversion = \"1.0.11\"\n\
                source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\
                checksum = \"49f1f14873335454500d59611f1cf4a4b0f786f9ac11f4312a78e4cf2566695b\"\n";
    fs::write(app.join("Cargo.lock"), lock).unwrap();
    for option in ["--offline", "--frozen"] {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["build", option])
            .current_dir(&app)
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env("CARGO_HOME", temp.path().join("cargo"))
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr).replace('│', "");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let is_refused = text.contains("offline mode was requested") && text.contains("itoa");
        assert!(!output.status.success() && is_refused, "{option}: {text}");
    }
    assert_eq!(fs::read_to_string(app.join("Cargo.lock")).unwrap(), lock);
}

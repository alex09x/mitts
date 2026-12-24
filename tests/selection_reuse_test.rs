/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What was compiled for one selection of packages serves the others (#417): `mitts build` and
//! `mitts build --workspace` compiled the members again in turn.

use std::fs;
use std::path::Path;
use std::process::Command;

fn package(dir: &Path, name: &str, rest: &str, lib: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let head = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    fs::write(dir.join("Cargo.toml"), head + rest).unwrap();
    fs::write(dir.join("src/lib.rs"), lib).unwrap();
}

#[test]
fn another_selection_compiles_only_what_is_new() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    let on_kit =
        "[dependencies]\nkit = { path = \"kit\" }\n\n[workspace]\nmembers = [\"kit\", \"asks\"]\n";
    package(&root, "app", on_kit, "#[test]\nfn t() { kit::f() }\n");
    fs::write(root.join("src/main.rs"), "fn main() { kit::f() }\n").unwrap();
    package(&root.join("kit"), "kit", "", "pub fn f() {}\n");
    // This one asks whether it was selected.
    let asks = "pub const S: Option<&str> = option_env!(\"CARGO_PRIMARY_PACKAGE\");\n";
    package(&root.join("asks"), "asks", "", asks);
    let compiled = |command: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(command.split(' '))
            .current_dir(&root)
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{command}\n{text}");
        let counted = text.split("compiled=").nth(1).expect(&text);
        let counted = counted.split(' ').next().unwrap();
        counted.parse::<u32>().unwrap()
    };
    // The library and the program of `app`, and `kit`.
    assert_eq!(compiled("build"), 3);
    for (command, expected) in [
        ("build --workspace", 1), // asks
        ("build", 0),
        ("build -p kit", 0),
        ("build --workspace", 0),
        ("test --workspace --no-run", 4), // a test executable of each target
        ("test --no-run", 0),
        ("test -p kit --no-run", 0),
        ("check --workspace", 4),
        ("check", 0),
        ("check -p kit", 0),
        ("build --workspace", 0),
    ] {
        assert_eq!(compiled(command), expected, "{command}");
    }
}

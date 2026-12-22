/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts rustc` takes any target and passes the arguments after `--` to it alone (#408). It took
//! only `--lib`, so `mitts expand` did not work either.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn package(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "#[cfg(special)]\ncompile_error!(\"the library got the arguments\");\npub fn f() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() { demo::f(); println!(\"special: {}\", cfg!(special)) }\n",
    )
    .unwrap();
}

fn rustc(root: &Path, args: &[&str]) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .arg("rustc")
        .args(args)
        .current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    (output, text)
}

#[test]
fn the_arguments_go_to_the_selected_target_alone() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    package(root);
    let program = root.join(format!("target/debug/demo{}", std::env::consts::EXE_SUFFIX));
    let says = |expected: &str| {
        let output = Command::new(&program).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    };

    let (output, text) = rustc(root, &["--profile", "check", "--bin", "demo"]);
    assert!(output.status.success(), "{text}");
    assert!(!program.exists(), "a check leaves no program");

    let (output, text) = rustc(root, &["--bin", "demo", "--", "--cfg", "special"]);
    assert!(output.status.success(), "{text}");
    says("special: true");
    let (output, text) = rustc(root, &[]);
    assert!(output.status.success(), "{text}");
    says("special: false");

    let (output, text) = rustc(root, &["--lib", "--", "--cfg", "special"]);
    assert!(!output.status.success());
    assert!(text.contains("the library got the arguments"), "{text}");
}

#[test]
fn arguments_for_several_targets_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    package(temp.path());
    for args in [&["--", "--cfg", "special"][..], &["--crate-type", "cdylib"]] {
        let (output, text) = rustc(temp.path(), args);
        assert!(!output.status.success(), "{args:?}");
        let text = text
            .replace("│", "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            text.contains("can only be passed to one target"),
            "{args:?}\n{text}"
        );
    }
}

/// `cargo expand` and scripts read what rustc prints there.
#[test]
fn what_rustc_prints_goes_to_stdout_every_time() {
    let temp = tempfile::tempdir().unwrap();
    package(temp.path());
    for _ in 0..2 {
        let args = ["--profile", "check", "--lib", "--", "--print", "crate-name"];
        let (output, text) = rustc(temp.path(), &args);
        assert!(output.status.success(), "{text}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "demo",
            "{text}"
        );
    }
}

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

/// An example, integration test or benchmark links the library, which gets no arguments.
#[test]
fn every_kind_of_target_can_be_the_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    package(root);
    for file in ["examples/show.rs", "tests/it.rs", "benches/speed.rs"] {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text =
            "#[cfg(not(special))]\ncompile_error!(\"no arguments\");\nfn main() { demo::f() }\n";
        fs::write(file, text).unwrap();
    }
    for target in [
        &["--example", "show"][..],
        &["--examples"],
        &["--test", "it"],
        &["--bench", "speed"],
    ] {
        let args = [target, &["--", "--cfg", "special"]].concat();
        let (output, text) = rustc(root, &args);
        assert!(output.status.success(), "{target:?}\n{text}");
    }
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

/// `cargo asm` reads the file from the `deps` directory.
#[test]
fn what_is_emitted_besides_the_library_stays_in_deps() {
    let temp = tempfile::tempdir().unwrap();
    package(temp.path());
    let deps = temp.path().join("target/release/deps");
    let assembly = || -> Vec<std::path::PathBuf> {
        let files = fs::read_dir(&deps).into_iter().flatten().flatten();
        let files = files.map(|entry| entry.path());
        files
            .filter(|p| p.extension().is_some_and(|e| e == "s"))
            .collect()
    };
    for _ in 0..2 {
        let args = [
            "--lib",
            "--release",
            "--",
            "--emit",
            "asm",
            "-Ccodegen-units=1",
        ];
        let (output, text) = rustc(temp.path(), &args);
        assert!(output.status.success(), "{text}");
        let found = assembly();
        assert_eq!(found.len(), 1, "{text}");
        // The second run finds it gone and takes it from the store.
        fs::remove_file(&found[0]).unwrap();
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

/// rust-analyzer learns the target's `cfg`s from `rustc --print`, and loads build scripts and
/// proc macros with `check --compile-time-deps`. It did neither with Mitts as its `cargo`.
#[test]
fn what_rust_analyzer_asks_for_is_answered() {
    let temp = tempfile::tempdir().unwrap();
    package(temp.path());
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
            .current_dir(temp.path())
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env("RUSTFLAGS", "--cfg mine")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}\n{errors}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let cfgs = run(&[
        "rustc",
        "-Z",
        "unstable-options",
        "--print",
        "cfg",
        "--",
        "-O",
    ]);
    let has = |cfg: &str| cfgs.lines().any(|line| line == cfg);
    assert!(has("mine"), "{cfgs}");
    assert!(
        has(&format!("target_os=\"{}\"", std::env::consts::OS)),
        "{cfgs}"
    );
    assert!(!has("debug_assertions"), "-O reaches rustc\n{cfgs}");
    assert!(!temp.path().join("target").exists(), "nothing is built");

    let records = run(&[
        "check",
        "--quiet",
        "--workspace",
        "--message-format=json",
        "--keep-going",
        "--compile-time-deps",
        "--all-targets",
        "-Zunstable-options",
    ]);
    assert!(
        records.contains("\"reason\":\"compiler-artifact\""),
        "{records}"
    );
}

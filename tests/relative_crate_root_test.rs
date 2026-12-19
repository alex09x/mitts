/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A workspace member's crate root reaches rustc and clippy-driver relative to the
//! workspace root, as under Cargo (#348): Clippy's `allow-panic-in-tests` recognises an
//! integration test by `path.starts_with("tests")`. Dep-info still tracks the file.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn mitts(dir: &Path, cache: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(dir)
        .env_remove("CARGO_TARGET_DIR")
        .env("MITTS_CACHE_DIR", cache)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).replace('\\', "/")
}

/// `clippy 0.1.100 (...)` → 100.
fn clippy_minor() -> Option<u32> {
    let out = Command::new("clippy-driver").arg("-V").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.split_whitespace()
        .nth(1)?
        .strip_prefix("0.1.")?
        .parse()
        .ok()
}

#[test]
fn integration_tests_reach_clippy_as_tests_paths() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let app = dir.path();
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::write(app.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    fs::write(app.join("clippy.toml"), "allow-panic-in-tests = true\n").unwrap();
    fs::write(
        app.join("tests/demo.rs"),
        "#![warn(clippy::panic)]\npub fn helper() { panic!() }\n",
    )
    .unwrap();

    let out = mitts(app, cache.path(), &["clippy", "--all-targets", "-v"]);
    let err = stderr(&out);
    assert!(out.status.success(), "{err}");
    let running = err
        .lines()
        .find(|l| l.contains("Running") && l.contains("--crate-name demo"))
        .unwrap_or_else(|| panic!("no clippy-driver line for demo:\n{err}"));
    // Windows quotes the arguments of the shown command.
    assert!(
        running.contains(" tests/demo.rs ") || running.contains(" 'tests/demo.rs' "),
        "{running}"
    );
    if clippy_minor().is_some_and(|minor| minor >= 100) {
        assert!(!err.contains("should not be present"), "{err}");
    }

    // The relative path in rustc's dep-info is resolved: an edit is still seen.
    fs::write(
        app.join("tests/demo.rs"),
        "#![warn(clippy::panic)]\npub fn helper() { panic!(\"x\") }\nfn unused_one() {}\n",
    )
    .unwrap();
    let out = mitts(app, cache.path(), &["clippy", "--all-targets"]);
    let err = stderr(&out);
    assert!(out.status.success(), "{err}");
    assert!(
        err.contains("unused_one"),
        "the edit was not linted:\n{err}"
    );

    // And a test build runs the edited file.
    let out = mitts(app, cache.path(), &["test", "--test", "demo"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

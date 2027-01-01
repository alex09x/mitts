/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Check which test bodies actually ran, including when no body should run.

use mitts::cli::coverage::resolve_llvm_tool;
use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"
[package]
name = "selection"
version = "0.1.0"
edition = "2021"
[[test]]
name = "custom"
path = "custom.rs"
harness = false
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
#[test] fn alpha() { std::fs::write("alpha.ran", "").unwrap(); }
#[test] fn alphabet() { std::fs::write("alphabet.ran", "").unwrap(); }
#[test] #[ignore] fn slow() { std::fs::write("slow.ran", "").unwrap(); }
"#,
    )
    .unwrap();
    fs::write(
        root.join("custom.rs"),
        r#"
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    std::fs::write("custom.ran", args.join("|")).unwrap();
}
"#,
    )
    .unwrap();
    dir
}

fn invoke(dir: &TempDir, action: &str, args: &[&str]) -> Output {
    let root = dir.path();
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(root)
        .args([action, "--offline", "-c=2", "--cache-dir"])
        .arg(root.join("cache"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .args(args)
        .env("CARGO_HOME", root.join("cargo"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap()
}

fn ran(dir: &TempDir) -> Vec<String> {
    let mut files: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".ran"))
        .collect();
    files.sort();
    files
}

#[test]
fn invalid_selection_never_runs_test_bodies() {
    let dir = project();
    for (flags, message) in [
        (
            &["--", "--ignored", "--include-ignored"][..],
            "mutually exclusive",
        ),
        (
            &["--ignored", "--", "--include-ignored"][..],
            "mutually exclusive",
        ),
        (&["--", "--skip"][..], "skip"),
        (&["--", "--exact=alpha"][..], "exact"),
        (&["--", "--ignored", "--ignored"][..], "ignored"),
    ] {
        let out = invoke(&dir, "test", &[&["--lib"][..], flags].concat());
        assert_eq!(ran(&dir), Vec::<String>::new(), "{flags:?} {out:?}");
        assert_eq!(out.status.code(), Some(101), "{flags:?} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(message),
            "{out:?}"
        );
    }
}

#[test]
fn listing_selected_tests_does_not_run_them() {
    let dir = project();
    let out = invoke(&dir, "test", &["--lib", "--", "--list", "--skip=alphabet"]);
    assert!(out.status.success(), "{out:?}");
    assert!(ran(&dir).is_empty(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("alpha: test") && !text.contains("alphabet: test"),
        "{text}"
    );
}

#[test]
fn ignored_after_separator_really_executes_only_the_ignored_test() {
    let dir = project();
    let out = invoke(&dir, "test", &["--lib", "--", "--ignored"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(ran(&dir), ["slow.ran"]);
}

#[test]
fn custom_harness_receives_its_arguments_verbatim() {
    let dir = project();
    let out = invoke(
        &dir,
        "test",
        &[
            "--test",
            "custom",
            "alpha",
            "--exact",
            "--ignored",
            "--",
            "--mode",
            "a b",
            "--skip",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let record = fs::read_to_string(dir.path().join("custom.ran")).unwrap();
    assert_eq!(record, "alpha|--exact|--ignored|--mode|a b|--skip");
}

#[test]
fn coverage_keeps_test_selection() {
    if resolve_llvm_tool("llvm-profdata").is_none() || resolve_llvm_tool("llvm-cov").is_none() {
        eprintln!("skipped: llvm-tools are not installed");
        return;
    }
    for cmd in ["test", "llvm-cov"] {
        let dir = project();
        let mut args = vec!["--lib", "--", "--skip", "alphabet"];
        if cmd == "test" {
            args.insert(0, "--coverage");
        }
        let out = invoke(&dir, cmd, &args);
        assert!(out.status.success(), "{cmd} {out:?}");
        assert_eq!(ran(&dir), ["alpha.ran"], "{cmd}");
    }
}

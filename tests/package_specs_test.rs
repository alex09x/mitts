/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `-p` and `--exclude` take patterns and package ids, as in Cargo (#409). `--exclude 'app*'` left
//! nothing out without a word, and `cargo asm` could not select the package it had read from
//! `metadata`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

fn workspace(root: &Path) {
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"app-core\", \"in-dir\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for (dir, name) in [("app", "app"), ("app-core", "app-core"), ("in-dir", "tool")] {
        let dir = root.join(dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "#[test]\nfn t() {}\n").unwrap();
    }
}

fn stdout(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}\n{errors}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The targets a command with JSON output reports.
fn targets(root: &Path, args: &[&str]) -> BTreeSet<String> {
    stdout(root, &[args, &["--message-format=json"]].concat())
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter_map(|record| Some(record["target"]["name"].as_str()?.to_string()))
        .collect()
}

#[test]
fn patterns_and_package_ids_select_packages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    let metadata = stdout(root, &["metadata", "--no-deps", "--format-version=1"]);
    let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
    let ids = metadata["workspace_members"].as_array().unwrap();
    let id = |name: &str| {
        let ending = format!("{name}@0.1.0");
        let mut ids = ids.iter().filter_map(|id| id.as_str());
        ids.find(|id| id.ends_with(&ending)).unwrap().to_string()
    };
    let tool = id("tool");
    for (args, expected) in [
        (&["-p", "app*"][..], &["app", "app_core"][..]),
        (&["-p", "app?core"], &["app_core"]),
        (&["-p", "app-core:0.1.0"], &["app_core"]),
        (&["-p", &tool], &["tool"]),
        (&["-p", tool.split('#').next().unwrap()], &["tool"]),
        (&["--workspace", "--exclude", "app*"], &["tool"]),
    ] {
        let expected: BTreeSet<String> = expected.iter().map(|name| name.to_string()).collect();
        for command in ["check", "clippy", "build"] {
            let args = [&[command], args].concat();
            assert_eq!(targets(root, &args), expected, "{args:?}");
        }
        let args = [&["test", "--no-run"], args].concat();
        assert_eq!(targets(root, &args), expected, "{args:?}");
    }
}

#[test]
fn a_pattern_that_matches_nothing_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    workspace(temp.path());
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["check", "-p", "lib*"])
        .current_dir(temp.path())
        .env("MITTS_CACHE_DIR", temp.path().join("cache"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && text.contains("`lib*`"),
        "{text}"
    );
}

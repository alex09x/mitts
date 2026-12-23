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
        // `path+file:///w/in-dir#tool@0.1.0`, and without the name when the directory has it.
        let endings = [format!("#{name}@0.1.0"), format!("/{name}#0.1.0")];
        let mut ids = ids.iter().filter_map(|id| id.as_str());
        let is_it = |id: &&str| endings.iter().any(|ending| id.ends_with(ending));
        ids.find(is_it).unwrap().to_string()
    };
    let tool = id("tool");
    for (args, expected) in [
        (&["-p", "app*"][..], &["app", "app_core"][..]),
        (&["-p", "app?core"], &["app_core"]),
        (&["-p", "app-core:0.1.0"], &["app_core"]),
        (&["-p", &tool], &["tool"]),
        (&["-p", tool.split('#').next().unwrap()], &["tool"]),
        (&["--workspace", "--exclude", "app*"], &["tool"]),
        (
            &["--workspace", "--exclude", "app@0.1.0"],
            &["app_core", "tool"],
        ),
        (
            &["--workspace", "--exclude", &id("app-core")],
            &["app", "tool"],
        ),
        (
            &["--workspace", "--exclude", "app@0.2.0"],
            &["app", "app_core", "tool"],
        ),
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

/// `run`, `rustc` and `rustdoc` work on one package. A pattern ran the first one it matched, and
/// `run -p app@0.1.0` found no package.
#[test]
fn commands_for_one_package_take_a_version_and_no_pattern() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    for name in ["app", "app-core"] {
        let text = format!("fn main() {{\n    println!(\"{name} runs\");\n}}\n");
        fs::write(root.join(name).join("src/main.rs"), text).unwrap();
    }
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
            .current_dir(root)
            .env("MITTS_CACHE_DIR", root.join("cache"))
            .output()
            .unwrap();
        let text = [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text));
        (output.status.success(), text.concat())
    };
    for spec in ["app@0.1.0", "app@0.1", "app:0.1.0", "app"] {
        let (success, text) = run(&["run", "-q", "-p", spec]);
        assert!(success && text.contains("app runs"), "{spec}\n{text}");
    }
    let registry = "registry+https://github.com/rust-lang/crates.io-index";
    for args in [
        &["run", "-p", "app@0.2"][..],
        &["run", "-p", "app*"],
        &["rustc", "-p", "app*"],
        &["rustdoc", "-p", "app*"],
        &["clean", "-p", "app*"],
        &["build", "-p", "path+file:///nowhere/app#0.1.0"],
        // The member of that name and version comes from no registry.
        &["run", "-p", &format!("{registry}#app@0.1.0")],
        &["build", "-p", &format!("{registry}#app@0.1.0")],
    ] {
        let (success, text) = run(args);
        assert!(!success, "{args:?}\n{text}");
        assert!(!text.contains("runs"), "{args:?}\n{text}");
    }
    let (success, text) = run(&["check", "--workspace", "--exclude", "nope"]);
    assert!(success, "{text}");
    let warning = "warning: excluded package(s) `nope` not found in workspace";
    assert_eq!(text.matches(warning).count(), 1, "{text}");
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

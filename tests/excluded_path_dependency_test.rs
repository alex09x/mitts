/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A path dependency the workspace excludes is no member, and neither is what only it reaches
//! (#406): `mitts test --workspace` ran the tests of vendored packages.

use std::fs;
use std::path::Path;
use std::process::Command;

fn package(root: &Path, dir: &str, dependency: &str) {
    let name = dir.rsplit('/').next().unwrap();
    let dir = root.join(dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"),
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        format!("#[test]\nfn of_{name}() {{}}\n"),
    )
    .unwrap();
}

#[test]
fn only_members_and_what_they_reach_are_tested() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nexclude = [\"vendor\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    package(
        root,
        "app",
        "vendored = { path = \"../vendor/vendored\" }\nhelper = { path = \"../helper\" }\n",
    );
    package(
        root,
        "vendor/vendored",
        "inner = { path = \"../../inner\" }\n",
    );
    package(root, "helper", "");
    package(root, "inner", "");
    let mitts = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
            .current_dir(root)
            .env("MITTS_CACHE_DIR", root.join("cache"))
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}\n{text}{errors}");
        text
    };
    let tests = mitts(&["test", "--workspace"]);
    // `helper` is a member: a path dependency inside the workspace that nothing excludes.
    for (name, runs) in [
        ("app", true),
        ("helper", true),
        ("vendored", false),
        ("inner", false),
    ] {
        let line = format!("test of_{name} ... ok");
        assert_eq!(tests.contains(&line), runs, "{name}\n{tests}");
    }
    let metadata = mitts(&["metadata", "--format-version", "1"]);
    let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
    assert_eq!(metadata["workspace_members"].as_array().unwrap().len(), 2);
    assert_eq!(metadata["packages"].as_array().unwrap().len(), 4);
}

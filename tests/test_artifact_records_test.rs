/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What cargo-nextest reads from Mitts (#344): `metadata --filter-platform`, then
//! `test --no-run --message-format json-render-diagnostics`. It takes the test binaries from
//! the `compiler-artifact` records whose profile is a test one, matched to the metadata's
//! packages by `package_id`. Mitts wrote no such records, and its metadata made a
//! `target/<triple>` directory that nextest took for a `--target` build.

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn mitts(project: &Path, cache: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(project)
        .args(args)
        .env("MITTS_CACHE_DIR", cache)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn host() -> String {
    let out = Command::new("rustc").arg("-vV").output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
        .unwrap()
}

#[test]
fn test_executables_are_reported_as_cargo_artifacts_nextest_can_match() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("my-pkg");
    let cache = temp.path().join("cache");
    fs::create_dir_all(project.join("src/bin")).unwrap();
    fs::create_dir_all(project.join("tests")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"my-pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn a() -> u32 { 1 }\n#[cfg(test)] mod t { #[test] fn ok() {} }\n",
    )
    .unwrap();
    fs::write(
        project.join("src/bin/cli.rs"),
        "fn main() {}\n#[test] fn ok() {}\n",
    )
    .unwrap();
    fs::write(project.join("tests/smoke.rs"), "#[test] fn ok() {}\n").unwrap();

    let platform = format!("--filter-platform={}", host());
    let metadata = mitts(
        &project,
        &cache,
        &["metadata", "--format-version=1", &platform],
    );
    assert!(
        !project.join("target").join(host()).exists(),
        "metadata wrote into target/"
    );
    let metadata: Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let package_id = metadata["packages"][0]["id"].as_str().unwrap().to_string();

    let out = mitts(
        &project,
        &cache,
        &[
            "test",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let records: Vec<Value> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    let tests: Vec<&Value> = records
        .iter()
        .filter(|r| r["reason"] == "compiler-artifact" && r["profile"]["test"] == true)
        .collect();
    let targets: BTreeSet<(String, String)> = tests
        .iter()
        .map(|r| {
            (
                r["target"]["kind"][0].as_str().unwrap().to_string(),
                r["target"]["name"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let expected: BTreeSet<(String, String)> =
        [("bin", "cli"), ("lib", "my_pkg"), ("test", "smoke")]
            .iter()
            .map(|(k, n)| (k.to_string(), n.to_string()))
            .collect();
    assert_eq!(targets, expected, "{stdout}");
    for record in &tests {
        assert_eq!(record["package_id"], package_id.as_str());
        let executable = record["executable"].as_str().unwrap();
        assert!(Path::new(executable).is_file(), "{executable}");
    }
    // The records come before the closing one, as under Cargo.
    assert_eq!(records.last().unwrap()["reason"], "build-finished");
}

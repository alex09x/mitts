/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str], policy: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.current_dir(dir)
        .args(args)
        .arg("--offline")
        .env("MITTS_CACHE_DIR", dir.parent().unwrap().join("store"))
        .env("MITTS_FAST_LOCK", "1")
        .env("CARGO_HOME", dir.parent().unwrap().join("cargo"))
        .env_remove("CARGO_BUILD_WARNINGS")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER");
    if let Some(value) = policy {
        cmd.env("CARGO_BUILD_WARNINGS", value);
    }
    cmd.output().unwrap()
}

fn project(src: &str) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    // Keep writes to the cache out of the directories the fast lock watches.
    let dir = temp.path().join("project");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir(dir.join(".cargo")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), src).unwrap();
    temp
}

#[test]
fn warnings_apply_to_fresh_and_cached_builds() {
    for command in ["build", "check"] {
        let temp = project("pub fn demo() { let unused = 1; }");
        let dir = &temp.path().join("project");
        let args = &[command];
        assert!(run(dir, args, None).status.success());
        for _ in 0..2 {
            let out = run(dir, args, Some("deny"));
            let text = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{text}");
            assert!(text.contains("build.warnings"), "{text}");
        }
        fs::write(dir.join(".cargo/config.toml"), "[build]\nwarnings='deny'").unwrap();
        assert_eq!(run(dir, args, None).status.code(), Some(101));
        assert!(run(dir, args, Some("warn")).status.success());
        let cli = [command, "--config", "build.warnings='deny'"];
        assert_eq!(run(dir, &cli, Some("allow")).status.code(), Some(101));
        let short = [command, "--message-format=short"];
        assert_eq!(run(dir, &short, None).status.code(), Some(101));
        let allowed = run(dir, args, Some("allow"));
        assert!(allowed.status.success());
        assert!(!String::from_utf8_lossy(&allowed.stderr).contains("unused variable"));
        let out = run(dir, &[command, "--message-format=json"], None);
        assert_eq!(out.status.code(), Some(101));
        let records: Vec<serde_json::Value> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(records.last().unwrap()["success"], false);
        fs::write(dir.join("src/lib.rs"), "pub fn demo() {}").unwrap();
        assert!(run(dir, args, None).status.success());
        assert!(!run(dir, args, Some("bogus")).status.success());
    }
}

#[test]
fn clean_deny_builds_take_the_fast_lock_only_after_checking_warnings() {
    for command in ["build", "check"] {
        for config in [true, false] {
            let temp = project("pub fn clean() {}");
            let dir = &temp.path().join("project");
            let setting = if config {
                fs::write(dir.join(".cargo/config.toml"), "[build]\nwarnings='deny'").unwrap();
                None
            } else {
                Some("deny")
            };
            let args = &[command, "--workspace"];
            for fast in [false, true, true] {
                let out = run(dir, args, setting);
                let text = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "{text}");
                assert_eq!(text.contains("fast_lock=1"), fast, "{command}: {text}");
            }
            let src = dir.join("src/lib.rs");
            fs::write(&src, "pub fn edited() { let unused = 1; }").unwrap();
            assert_eq!(run(dir, args, setting).status.code(), Some(101));
            for policy in ["allow", "warn"] {
                assert!(run(dir, args, Some(policy)).status.success());
                assert_eq!(run(dir, args, setting).status.code(), Some(101));
            }
            fs::write(src, "pub fn fixed() {}").unwrap();
            assert!(run(dir, args, setting).status.success());
            let out = run(dir, args, setting);
            assert!(String::from_utf8_lossy(&out.stderr).contains("fast_lock=1"));
        }
    }
}

#[test]
fn warnings_in_build_script_code_are_distinct_from_script_messages() {
    let temp = project("");
    let dir = &temp.path().join("project");
    let path = dir.join("build.rs");
    fs::write(&path, r#"fn main(){println!("cargo:warning=notice");}"#).unwrap();
    assert!(run(dir, &["build"], Some("deny")).status.success());
    fs::write(path, "fn main(){let unused = 1;}").unwrap();
    assert!(run(dir, &["build"], None).status.success());
    assert_eq!(run(dir, &["build"], Some("deny")).status.code(), Some(101));
}

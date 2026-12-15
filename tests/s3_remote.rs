// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::{path::Path, process::Command};

#[test]
#[ignore = "needs a disposable S3 bucket and unique MITTS_S3_PREFIX"]
fn restores_registry_library_into_empty_store() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::create_dir(dir.join("src")).unwrap();
    for path in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
        std::fs::copy(Path::new("fixtures/hello-rust").join(path), dir.join(path)).unwrap();
    }
    let build = |mode: &str, cache: &str, target: &str, extra: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
        let profile = if mode == "write-only" {
            "MITTS_TEST_WRITER_PROFILE"
        } else {
            "MITTS_TEST_READER_PROFILE"
        };
        if let Some(name) = std::env::var_os(profile) {
            command.env("MITTS_S3_PROFILE", name);
        }
        let result = command
            .current_dir(dir)
            .env("CARGO_HOME", dir.join("cargo-home"))
            .args(["build", "--locked", "--cache-dir"])
            .arg(dir.join(cache))
            .arg("--target-dir")
            .arg(dir.join(target))
            .arg("-v")
            .args(extra)
            .env("MITTS_S3_MODE", mode)
            .env("MITTS_LOG_KEYS", "1")
            .env("MITTS_CACHE_DIR", dir.join(cache))
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stderr),
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(result.status.success(), "{log}");
        let exe = dir
            .join(target)
            .join("debug")
            .join(format!("hello-rust{}", std::env::consts::EXE_SUFFIX));
        let run = Command::new(exe).output().unwrap();
        assert!(run.status.success());
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "Hello from Mitts fixture: 42"
        );
        log
    };
    let role = std::env::var("MITTS_S3_TEST_ROLE").unwrap_or_else(|_| "both".into());
    assert!(matches!(role.as_str(), "both" | "writer" | "reader"));
    if role != "reader" {
        let first = build("write-only", "a", "target-a", &[]);
        assert!(!first.contains("S3 publication failed"), "{first}");
        if role == "writer" {
            return;
        }
    }
    let second = build("read-only", "b", "target-b", &[]);
    assert!(second.contains("[mitts::s3] imported itoa"), "{second}");
    assert!(!second.contains("[mitts::compile] • itoa"), "{second}");
    let local = build("off", "b", "target-c", &[]);
    assert!(!local.contains("[mitts::compile] • itoa"), "{local}");
    let changed = build(
        "read-only",
        "d",
        "target-d",
        &["--config", "profile.dev.opt-level=1"],
    );
    assert!(!changed.contains("[mitts::s3] imported itoa"), "{changed}");
    let native = build(
        "read-only",
        "e",
        "target-e",
        &["--config", "build.rustflags=['-Ctarget-cpu=native']"],
    );
    assert!(!native.contains("[mitts::s3] imported itoa"), "{native}");
}

// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#[path = "support/cache_namespace.rs"]
mod cache_ns;
use cache_ns::rust_cache;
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
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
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
    let local = build("read-only", "b", "target-c", &["--offline"]);
    assert!(!local.contains("[mitts::compile] • itoa"), "{local}");
    let objects = rust_cache(dir.join("b")).join("cas");
    for entry in mitts::core::cache_layout::entries(&objects).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(memchr::memmem::find(&bytes, dir.to_string_lossy().as_bytes()).is_none());
            remove_fixture(&path);
        }
    }
    let repaired = build("read-only", "b", "target-repair", &[]);
    assert!(repaired.contains("[mitts::s3] imported itoa"), "{repaired}");
    assert!(!repaired.contains("[mitts::compile] • itoa"), "{repaired}");
    let object = mitts::core::cache_layout::entries(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let expected = std::fs::read(&object).unwrap();
    let mut broken = expected.clone();
    broken[0] ^= 1;
    // Replace the directory entry, never write through a store hardlink.
    remove_fixture(&object);
    std::fs::write(&object, broken).unwrap();
    #[cfg(unix)]
    {
        let mut permissions = object.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&object, permissions).unwrap();
    }
    let repaired = build("read-only", "b", "target-corrupt", &[]);
    assert!(repaired.contains("[mitts::s3] imported itoa"), "{repaired}");
    assert_eq!(std::fs::read(&object).unwrap(), expected);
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

fn remove_fixture(path: &Path) {
    #[cfg(windows)]
    {
        // Windows requires clearing FILE_ATTRIBUTE_READONLY before unlink.
        #[allow(clippy::permissions_set_readonly_false)]
        fn clear_read_only(path: &Path) {
            let mut permissions = path.metadata().unwrap().permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(path, permissions).unwrap();
        }
        clear_read_only(path);
    }
    std::fs::remove_file(path).unwrap();
}

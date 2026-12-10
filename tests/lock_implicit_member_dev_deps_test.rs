/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A path dependency inside a workspace is a member even when no `members` list names it,
//! and Cargo writes its dev-dependencies into Cargo.lock. parking_lot's `[workspace]` lists
//! no members; Mitts' lockfile left out `static_assertions`, the dev-dependency of its
//! `lock_api`, and lock_api's tests stopped at `unresolved import static_assertions`.
//! A path dependency under an `exclude` path stays a plain dependency.

#[path = "support/mock_registry.rs"]
mod mock_registry;

use mock_registry::{serve, version};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn package(dir: &Path, name: &str, tail: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{tail}"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "").unwrap();
}

#[test]
fn an_unlisted_path_member_has_its_dev_dependencies_locked() {
    let registry = serve(vec![
        version("devonly", "1.0.0"),
        version("skipped", "1.0.0"),
    ]);
    let tmp = TempDir::new().unwrap();
    let app = tmp.path().join("app");
    package(
        &app,
        "app",
        "[dependencies]\ninner = { path = \"inner\" }\nouter = { path = \"vendor/outer\" }\n\n\
         [workspace]\nexclude = [\"vendor\"]\n",
    );
    package(
        &app.join("inner"),
        "inner",
        "[dev-dependencies]\ndevonly = \"1\"\n",
    );
    package(
        &app.join("vendor/outer"),
        "outer",
        "[dev-dependencies]\nskipped = \"1\"\n",
    );
    fs::create_dir_all(app.join(".cargo")).unwrap();
    fs::write(
        app.join(".cargo/config.toml"),
        registry.source_replacement(),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .arg("generate-lockfile")
        .current_dir(&app)
        .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
        .env("MITTS_SPARSE_INDEX_URL", "http://127.0.0.1:9")
        .env("MITTS_CRATES_IO_URL", "http://127.0.0.1:9")
        .env("MITTS_NET_RETRY", "0")
        .env("CI", "true")
        .output()
        .expect("run mitts");
    assert!(
        out.status.success(),
        "generate-lockfile failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lock = fs::read_to_string(app.join("Cargo.lock")).unwrap();
    assert!(
        lock.contains("name = \"devonly\""),
        "inner is a member: its dev-dependency is locked\n{lock}"
    );
    assert!(
        !lock.contains("name = \"skipped\""),
        "vendor/outer is excluded: its dev-dependency is not locked\n{lock}"
    );
}

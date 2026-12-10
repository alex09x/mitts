/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A member may depend on the workspace's own crate by path and on a published version of
//! the same crate under another name. walkdir's `walkdir-list` has `walkdir = { path = ".." }`
//! (3.1.0) and `walkdir2 = { package = "walkdir", version = "2" }`. Cargo locks both; the
//! lockfile Mitts wrote left the published one out, so `walkdir2` was missing and `walkdir`
//! resolved to the wrong crate.

#[path = "support/mock_registry.rs"]
mod mock_registry;

use mock_registry::{serve, version};
use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn a_member_builds_against_the_path_crate_and_its_published_namesake() {
    let registry = serve(vec![version("wk", "2.0.0")]);
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("wk");
    let lister = root.join("lister");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(lister.join("src")).unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        registry.source_replacement(),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"wk\"\nversion = \"3.0.0\"\nedition = \"2021\"\n\n\
         [workspace]\nmembers = [\"lister\"]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn local() -> i32 { 3 }\n").unwrap();
    fs::write(
        lister.join("Cargo.toml"),
        "[package]\nname = \"lister\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nwk = { path = \"..\" }\nwk2 = { package = \"wk\", version = \"2\" }\n",
    )
    .unwrap();
    // `local` exists only in the path crate, `hello` only in the published one.
    fs::write(
        lister.join("src/main.rs"),
        "fn main() { println!(\"{} {}\", wk::local(), wk2::hello()); }\n",
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["run", "-p", "lister"])
        .current_dir(&root)
        .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
        .env("MITTS_SPARSE_INDEX_URL", "http://127.0.0.1:9")
        .env("MITTS_CRATES_IO_URL", "http://127.0.0.1:9")
        .env("MITTS_NET_RETRY", "0")
        .env("CI", "true")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("run mitts");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("3 wk"),
        "lister links the path wk and the published wk:\n{stdout}\n{stderr}"
    );
    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap();
    assert!(
        lock.contains("\"wk 2.0.0\"") && lock.contains("\"wk 3.0.0\""),
        "both versions are locked and named with their version:\n{lock}"
    );
}

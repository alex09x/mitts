/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `target/` keeps the current version of a dependency, not every version it built.
//!
//! Files in `target/<profile>/deps` carry the unit's key in their names, so every new key
//! (here: other RUSTFLAGS) left another `lib<dep>-<key>.rlib` beside the old ones and none
//! was ever removed; build hosts had 20 versions of one crate in a target. A build now
//! removes every other version of the files it used.

#[path = "support/mock_registry.rs"]
mod mock_registry;

use mock_registry::{serve, version};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn mitts(root: &Path, cache: &Path, args: &[&str], rustflags: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(root)
        .env("MITTS_CACHE_DIR", cache)
        .env("RUSTFLAGS", rustflags)
        .env("MITTS_SPARSE_INDEX_URL", "http://127.0.0.1:9")
        .env("MITTS_CRATES_IO_URL", "http://127.0.0.1:9")
        .env("MITTS_NET_RETRY", "0")
        .env("CI", "true")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .output()
        .expect("run mitts");
    assert!(
        out.status.success(),
        "mitts {args:?} with RUSTFLAGS={rustflags:?}:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The names in `target/debug/deps` that start with `prefix` and end with `suffix`.
fn deps_named(root: &Path, prefix: &str, suffix: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join("target/debug/deps"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(prefix) && n.ends_with(suffix))
        .collect();
    names.sort();
    names
}

#[test]
fn a_new_version_of_a_dependency_replaces_the_old_one_in_target() {
    let registry = serve(vec![version("tdep", "1.0.0")]);
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("app");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        registry.source_replacement(),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ntdep = \"1\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"{}\", tdep::hello()); }\n",
    )
    .unwrap();

    // Three option changes in a row (an unused `--cfg` each): every one gives the dependency
    // a new key, as an edit or a new flag would.
    let last = "--cfg changed_option_3";
    for flags in ["--cfg changed_option_1", "--cfg changed_option_2", last] {
        mitts(&root, &cache, &["build"], flags);
    }
    let rlibs = deps_named(&root, "libtdep-", ".rlib");
    assert_eq!(rlibs.len(), 1, "only the current version stays: {rlibs:?}");
    let rmetas = deps_named(&root, "libtdep-", ".rmeta");
    assert!(rmetas.len() <= 1, "and its metadata: {rmetas:?}");

    // Nothing changed for the dependency: `mitts check` uses the very same build of it, and
    // the file stays where it is, neither rebuilt nor removed.
    mitts(&root, &cache, &["check"], last);
    mitts(&root, &cache, &["build"], last);
    assert_eq!(
        deps_named(&root, "libtdep-", ".rlib"),
        rlibs,
        "the same file"
    );
    let rmetas = deps_named(&root, "libtdep-", ".rmeta");
    assert!(rmetas.len() <= 1, "one metadata file: {rmetas:?}");
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 323: `mitts test --no-run` kept every freshly linked test executable twice, in
//! `<profile>/deps` and as a byte-identical store object on another inode. A fresh
//! executable is now placed as a cache hit places it, so with store links the target and
//! the store hold one copy. Tests still run, a removed executable comes back without a
//! compile, and an executable a user replaces or edits in place never reaches the store
//! or a later build.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const PROFILE: &str = "fasttest";

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("ws");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"dupes\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [profile.fasttest]\ninherits = \"dev\"\nincremental = true\ndebug = \"line-tables-only\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn answer() -> u32 { 42 }\n#[test]\nfn unit() { assert_eq!(answer(), 42); }\n",
    )
    .unwrap();
    for name in ["alpha", "beta"] {
        fs::write(
            root.join(format!("tests/{name}.rs")),
            format!("#[test]\nfn {name}() {{ assert_eq!(dupes::answer(), 42); }}\n"),
        )
        .unwrap();
    }
    dir
}

fn mitts(dir: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .args(["--profile", PROFILE, "--offline", "--cache-dir"])
        .arg(dir.join("cache"))
        .current_dir(dir.join("ws"))
        .env("CARGO_HOME", dir.join("cargo-home"))
        // Links, not reflinks, whatever the filesystem: the case that kept two copies.
        .env("MITTS_STORE_HARDLINKS", "1")
        .env_remove("MITTS_SHARE_WORKSPACE_CRATES")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn compiled(out: &Output) -> usize {
    let stderr = String::from_utf8_lossy(&out.stderr);
    stderr
        .lines()
        .filter_map(|l| l.split("compiled=").nth(1))
        .filter_map(|rest| rest.split_whitespace().next()?.parse().ok())
        .next_back()
        .unwrap_or_else(|| panic!("no stats line:\n{stderr}"))
}

/// The test executables in `<profile>/deps`.
fn test_executables(dir: &Path) -> Vec<PathBuf> {
    let deps = dir.join("ws/target").join(PROFILE).join("deps");
    let mut found: Vec<PathBuf> = fs::read_dir(deps)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_none() && p.is_file())
        .filter(|p| fs::metadata(p).unwrap().permissions().mode() & 0o111 != 0)
        .collect();
    found.sort();
    found
}

/// Regular files at least `min` bytes long under `roots`, by content, with their inodes.
fn copies(roots: &[PathBuf], min: u64) -> BTreeMap<Vec<u8>, Vec<(PathBuf, u64)>> {
    fn walk(dir: &Path, min: u64, out: &mut BTreeMap<Vec<u8>, Vec<(PathBuf, u64)>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(&path, min, out);
            } else if meta.is_file() && meta.len() >= min {
                let bytes = fs::read(&path).unwrap();
                out.entry(bytes).or_default().push((path, meta.ino()));
            }
        }
    }
    let mut out = BTreeMap::new();
    for root in roots {
        walk(root, min, &mut out);
    }
    out
}

#[test]
fn a_fresh_test_executable_is_kept_once_and_stays_isolated() {
    let dir = project();
    let d = dir.path();
    let first = mitts(d, &["test", "--no-run"]);
    assert!(
        compiled(&first) >= 3,
        "the library and three test executables"
    );
    let executables = test_executables(d);
    assert_eq!(executables.len(), 3, "{executables:?}");

    // One inode per content across the target (with its store) and the shared cache.
    let roots = [d.join("ws/target"), d.join("cache")];
    for exe in &executables {
        let bytes = fs::read(exe).unwrap();
        let all = copies(&roots, 1)
            .remove(&bytes)
            .expect("the executable itself");
        let inodes: std::collections::BTreeSet<u64> = all.iter().map(|(_, i)| *i).collect();
        assert_eq!(inodes.len(), 1, "two copies of {}: {all:?}", exe.display());
        assert!(all.len() >= 2, "stored as well as placed: {all:?}");
        let mode = fs::metadata(exe).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o555,
            "a link to the store object carries no write bits"
        );
    }

    // The tests are found and run.
    let run = mitts(d, &["test"]);
    let stdout = String::from_utf8_lossy(&run.stdout);
    for name in ["unit", "alpha", "beta"] {
        assert!(stdout.contains(&format!("test {name} ... ok")), "{stdout}");
    }

    // A removed executable comes back from the store without a compile.
    let alpha = executables
        .iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().contains("alpha"))
        .unwrap_or_else(|| panic!("{executables:?}"))
        .clone();
    let alpha_bytes = fs::read(&alpha).unwrap();
    fs::remove_file(&alpha).unwrap();
    assert_eq!(compiled(&mitts(d, &["test", "--no-run"])), 0);
    assert_eq!(fs::read(&alpha).unwrap(), alpha_bytes);

    // Replaced by another file: the store keeps the original, the next build puts it back.
    fs::remove_file(&alpha).unwrap();
    fs::write(&alpha, b"#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&alpha, fs::Permissions::from_mode(0o755)).unwrap();
    mitts(d, &["test", "--no-run"]);
    assert_eq!(fs::read(&alpha).unwrap(), alpha_bytes);

    // Edited in place through the shared inode (chmod u+w first): the damaged object is
    // detected by its write bits, dropped and rebuilt, and the tests still pass.
    let mut perms = fs::metadata(&alpha).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&alpha, perms).unwrap();
    fs::write(&alpha, b"#!/bin/sh\nexit 1\n").unwrap();
    let run = mitts(d, &["test"]);
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("test alpha ... ok"),
        "{}",
        String::from_utf8_lossy(&run.stdout)
    );
    // On macOS a program names its object files, and those have other names after each compile,
    // under Cargo too.
    if !cfg!(target_os = "macos") {
        let bytes = fs::read(&alpha).unwrap();
        assert!(bytes == alpha_bytes, "rebuilt, same bytes");
    }
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 296: the root workspace lists `inside/member`, and `inside/Cargo.toml` is a
//! workspace of its own with a different `[workspace.dependencies]` entry. Run from the
//! root, Cargo gives the member the root's entry (the root is already loaded); run from
//! `inside/`, the inner one. Mitts always took the nearest workspace, so from the root it
//! linked the wrong package and `--locked` called the lockfile incompatible.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn shared(root: &Path, dir: &str, version: &str, which: &str) {
    write(
        root,
        &format!("{dir}/Cargo.toml"),
        &format!("[package]\nname = \"shared\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
    );
    write(
        root,
        &format!("{dir}/src/lib.rs"),
        &format!("pub const WHICH: &str = \"{which}\";\n"),
    );
}

fn layout() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"inside/member\"]\nresolver = \"2\"\n\
         [workspace.dependencies]\nshared = { path = \"outer-shared\", version = \"=2.0.0\" }\n",
    );
    write(
        &root,
        "inside/Cargo.toml",
        "[workspace]\nmembers = [\"member\"]\nresolver = \"2\"\n\
         [workspace.dependencies]\nshared = { path = \"inner-shared\", version = \"=1.0.0\" }\n",
    );
    write(
        &root,
        "inside/member/Cargo.toml",
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
         [dependencies]\nshared.workspace = true\n",
    );
    write(
        &root,
        "inside/member/src/main.rs",
        "fn main() { println!(\"{}\", shared::WHICH); }\n",
    );
    shared(&root, "outer-shared", "2.0.0", "outer");
    shared(&root, "inside/inner-shared", "1.0.0", "inner");
    dir
}

/// `mitts run` from `cwd` (relative to the layout root); the program's output.
fn run_from(dir: &Path, cwd: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["run", "-q", "-p", "member", "--offline", "--cache-dir"])
        .arg(dir.join("cache"))
        .current_dir(dir.join("ws").join(cwd))
        .env("CARGO_HOME", dir.join("cargo-home"))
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn the_invoking_workspace_supplies_inherited_dependencies() {
    let d = layout();
    assert_eq!(run_from(d.path(), "."), "outer", "run from the outer root");
    assert_eq!(
        run_from(d.path(), "inside"),
        "inner",
        "run from the inner root"
    );

    // The lockfile written from the root names the root's package (0.5.21 wrote the inner
    // 1.0.0 here while linking the outer one), and `--locked` accepts it.
    let lock = fs::read_to_string(d.path().join("ws/Cargo.lock")).unwrap();
    assert!(lock.contains("version = \"2.0.0\""), "{lock}");
    assert!(!lock.contains("version = \"1.0.0\""), "{lock}");
    // `fetch` checks the lock outside a build's manifest snapshot; it failed on Freenet.
    for command in ["build", "fetch"] {
        let locked = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args([command, "--locked", "--offline", "--cache-dir"])
            .arg(d.path().join("cache"))
            .current_dir(d.path().join("ws"))
            .env("CARGO_HOME", d.path().join("cargo-home"))
            .env_remove("MITTS_CACHE_DIR")
            .output()
            .unwrap();
        assert!(
            locked.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&locked.stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(d.path().join("ws/Cargo.lock")).unwrap(),
        lock,
        "--locked leaves the lockfile as it was"
    );
}

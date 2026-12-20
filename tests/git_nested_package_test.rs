/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A git dependency whose package sits deep in the repository, the way microsoft/mimalloc
//! keeps its crate in `contrib/rust` with no manifest at the root. Cargo searches the whole
//! checkout (`read_packages`); Mitts looked only at the root, its workspace members, direct
//! subdirectories and `crates/*`, and failed with "has no package named mimalloc".

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_git_package_two_levels_below_the_root_is_found() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("repo");
    write(&repo.join("README.md"), "C library\n");
    write(
        &repo.join("contrib/rust/Cargo.toml"),
        "[package]\nname = \"nested\"\nversion = \"3.7.0\"\nedition = \"2021\"\n\n\
         [workspace]\nmembers = [\"sys\"]\n\n[dependencies]\nnested-sys = { path = \"sys\" }\n",
    );
    write(
        &repo.join("contrib/rust/src/lib.rs"),
        "pub fn value() -> u32 { nested_sys::VALUE }\n",
    );
    write(
        &repo.join("contrib/rust/sys/Cargo.toml"),
        "[package]\nname = \"nested-sys\"\nversion = \"3.7.0\"\nedition = \"2021\"\n",
    );
    write(
        &repo.join("contrib/rust/sys/src/lib.rs"),
        "pub const VALUE: u32 = 37;\n",
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "nested"]);

    let app = temp.path().join("app");
    write(
        &app.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nnested = {{ git = \"file://{}\" }}\n",
            repo.display()
        ),
    );
    write(
        &app.join("src/main.rs"),
        "fn main() { println!(\"{}\", nested::value()); }\n",
    );
    fs::create_dir_all(temp.path().join("cargo_home")).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["build", "--manifest-path"])
        .arg(app.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(temp.path().join("cache"))
        .env("CI", "true")
        .env("CARGO_HOME", temp.path().join("cargo_home"))
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(app.join("target/debug/app")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "37");
}

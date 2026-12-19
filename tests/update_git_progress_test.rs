/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #341: `mitts update` with git dependencies printed only `Updating crates.io
//! index` for minutes while git fetched repositories and updated submodules. Like Cargo,
//! it now names each repository it fetches and each submodule update; `--quiet` keeps
//! stderr empty of them.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A bare repository `name.git` under `root` holding one library package.
fn package_repo(root: &Path, name: &str) -> String {
    let work = root.join(format!("{name}_work"));
    fs::create_dir_all(work.join("src")).unwrap();
    fs::write(
        work.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .unwrap();
    fs::write(work.join("src/lib.rs"), "pub fn n() -> u32 { 1 }\n").unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let bare = format!("{name}.git");
    git(
        root,
        &["clone", "-q", "--bare", &format!("{name}_work"), &bare],
    );
    format!("file://{}", root.join(bare).display())
}

/// `outer` carries `inner` as a submodule, as the reporter's repositories did.
fn repos(root: &Path) -> (String, String) {
    let inner = package_repo(root, "inner");
    let work = root.join("outer_work");
    fs::create_dir_all(work.join("src")).unwrap();
    fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = \"outer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(work.join("src/lib.rs"), "pub fn m() -> u32 { 2 }\n").unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["submodule", "add", "-q", &inner, "vendor/inner"]);
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(root, &["clone", "-q", "--bare", "outer_work", "outer.git"]);
    let outer = format!("file://{}", root.join("outer.git").display());
    (outer, inner)
}

fn update(app: &Path, cache: &Path, extra: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .arg("update")
        .args(extra)
        .arg("--manifest-path")
        .arg(app.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(cache)
        .env("CI", "true")
        .env("CARGO_HOME", app.join("cargo-home"))
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .env_remove("MITTS_CACHE_DIR")
        .output()
        .expect("run mitts");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "mitts update failed:\n{stderr}");
    stderr
}

#[test]
fn update_names_each_git_repository_and_submodule_update() {
    let temp = TempDir::new().unwrap();
    let (outer, inner) = repos(temp.path());
    let app = temp.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("Cargo.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nouter = {{ git = \"{outer}\" }}\ninner = {{ git = \"{inner}\" }}\n"
        ),
    )
    .unwrap();
    fs::write(app.join("src/lib.rs"), "").unwrap();

    let err = update(&app, &temp.path().join("cache"), &[]);
    for url in [&outer, &inner] {
        let line = format!("    Updating git repository `{url}`");
        assert_eq!(
            err.matches(&line).count(),
            1,
            "one line per repository expected:\n{err}"
        );
    }
    assert!(
        err.contains(&format!("    Updating git submodules of `{outer}`")),
        "submodule update not reported:\n{err}"
    );
    assert!(app.join("Cargo.lock").is_file());

    fs::remove_file(app.join("Cargo.lock")).unwrap();
    let quiet = update(&app, &temp.path().join("cache2"), &["--quiet"]);
    assert!(
        !quiet.contains("git repository"),
        "--quiet printed:\n{quiet}"
    );
}

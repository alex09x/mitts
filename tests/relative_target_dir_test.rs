/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A relative `--target-dir` or `CARGO_TARGET_DIR` is resolved against the current
//! directory, as under Cargo. rustc for a package outside the workspace runs in that
//! package's directory, where a relative `-L dependency=` names nothing: a dependency's own
//! dependencies were not found (E0463).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn package(dir: &Path, name: &str, dep: Option<&str>, body: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let deps = dep
        .map(|d| format!("[dependencies]\n{d} = {{ path = \"../{d}\" }}\n"))
        .unwrap_or_default();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{deps}"),
    )
    .unwrap();
    let file = if name == "app" { "main.rs" } else { "lib.rs" };
    fs::write(dir.join("src").join(file), body).unwrap();
}

fn mitts(dir: &Path, cache: &Path, args: &[&str], env_target: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.args(args)
        .current_dir(dir)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env("MITTS_CACHE_DIR", cache);
    if let Some(target) = env_target {
        cmd.env("CARGO_TARGET_DIR", target);
    }
    cmd.output().unwrap()
}

#[test]
fn a_relative_target_dir_finds_the_dependencies_of_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let r = root.path();
    package(&r.join("c"), "c", None, "pub fn c() -> u32 { 1 }\n");
    package(
        &r.join("b"),
        "b",
        Some("c"),
        "pub fn b() -> u32 { c::c() + 1 }\n",
    );
    package(
        &r.join("a"),
        "a",
        Some("b"),
        "pub fn a() -> u32 { b::b() + 1 }\n",
    );
    package(
        &r.join("app"),
        "app",
        Some("a"),
        "fn main() { println!(\"{}\", a::a()); }\n",
    );
    let app = r.join("app");

    let out = mitts(
        &app,
        cache.path(),
        &["build", "--target-dir", "out/flag"],
        None,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(app.join("out/flag/debug").is_dir());

    let out = mitts(&app, cache.path(), &["build"], Some("out/env"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(app.join("out/env/debug").is_dir());
}

/*
 * Mitts Build — manifests written in TOML 1.1 syntax
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo reads manifests as TOML 1.1, so an inline table can span lines and end
//! with a trailing comma. Mitts must accept the same manifests.

use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn multi_line_inline_tables_in_root_and_member_manifests_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        r#"[workspace]
resolver = "2"
members = ["dep", "app"]

[workspace.dependencies]
dep = {
  path = "dep",
  version = "0.1.0",
}
"#,
    );
    write(
        &root,
        "dep/Cargo.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(&root, "dep/src/lib.rs", "pub fn answer() -> i32 { 42 }\n");
    write(
        &root,
        "app/Cargo.toml",
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
dep = {
  workspace = true,
}
"#,
    );
    write(
        &root,
        "app/src/main.rs",
        "fn main() { assert_eq!(dep::answer(), 42); }\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(&root)
        .args(["build", "--offline", "--cache-dir"])
        .arg(temp.path().join("cache"))
        .arg("--target-dir")
        .arg(temp.path().join("target"))
        .env_remove("MITTS_CACHE_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let exe = format!("app{}", std::env::consts::EXE_SUFFIX);
    assert!(temp.path().join("target/debug").join(exe).is_file());
}

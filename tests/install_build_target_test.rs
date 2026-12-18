/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 328: `mitts install` with `build.target` in the Cargo configuration. The build
//! puts the executable in `<target-dir>/<triple>/release/`, even for the host's triple, as
//! under Cargo; install looked for it in `<target-dir>/release/` and failed.

use std::fs;
use std::process::Command;

fn host() -> String {
    let out = Command::new("rustc").arg("-vV").output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
        .unwrap()
}

#[test]
fn install_finds_the_executable_built_for_the_configured_target() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("path-probe");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::create_dir_all(pkg.join(".cargo")).unwrap();
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"path-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/main.rs"),
        "fn main() { println!(\"probe\"); }\n",
    )
    .unwrap();
    let triple = host();
    fs::write(
        pkg.join(".cargo/config.toml"),
        format!("[build]\ntarget = \"{triple}\"\n"),
    )
    .unwrap();
    let dest = dir.path().join("dest");
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args([
            "install",
            "--path",
            ".",
            "--no-track",
            "--offline",
            "--root",
        ])
        .arg(&dest)
        .arg("--target-dir")
        .arg(pkg.join("target"))
        .current_dir(&pkg)
        .env("MITTS_CACHE_DIR", dir.path().join("cache"))
        .env("CARGO_HOME", dir.path().join("cargo-home"))
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exe = dest
        .join("bin")
        .join(format!("path-probe{}", std::env::consts::EXE_SUFFIX));
    assert!(exe.is_file(), "{}", String::from_utf8_lossy(&out.stderr));
    let ran = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "probe\n");
    assert!(pkg
        .join("target")
        .join(&triple)
        .join("release")
        .join(format!("path-probe{}", std::env::consts::EXE_SUFFIX))
        .is_file());
}

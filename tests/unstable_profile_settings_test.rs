/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 339: the profile settings Cargo takes behind `cargo-features`: `rustflags` (in the
//! manifest or the Cargo configuration), `panic = "immediate-abort"`, `codegen-backend` and
//! `trim-paths`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn project(root: &Path, profile: &str, config: Option<&str>) -> std::path::PathBuf {
    let dir = root.join("app");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "cargo-features = [\"profile-rustflags\", \"panic-immediate-abort\", \
             \"codegen-backend\", \"trim-paths\"]\n\
             [package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{profile}"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("src/main.rs"),
        "fn main() { if cfg!(from_profile) { println!(\"profile\") } else { println!(\"plain\") } }\n",
    )
    .unwrap();
    if let Some(config) = config {
        fs::create_dir_all(dir.join(".cargo")).unwrap();
        fs::write(dir.join(".cargo/config.toml"), config).unwrap();
    }
    dir
}

fn mitts(root: &Path, dir: &Path, toolchain: Option<&str>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.args(args)
        .current_dir(dir)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER");
    if let Some(t) = toolchain {
        cmd.env("RUSTUP_TOOLCHAIN", t);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn profile_rustflags_from_the_manifest_and_the_configuration_reach_rustc() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = project(
        root,
        "[profile.dev]\nrustflags = [\"--cfg\", \"from_profile\"]\n",
        None,
    );
    assert_eq!(stdout(&mitts(root, &dir, None, &["run", "-q"])), "profile");

    // The flags are part of the unit key: without them the program is built again.
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    assert_eq!(stdout(&mitts(root, &dir, None, &["run", "-q"])), "plain");

    // `[profile.dev] rustflags` in .cargo/config.toml, as FuncTerm sets it.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = project(
        root,
        "",
        Some("[profile.dev]\nrustflags = [\"--cfg\", \"from_profile\"]\n"),
    );
    assert_eq!(stdout(&mitts(root, &dir, None, &["run", "-q"])), "profile");
}

/// Needs a nightly toolchain with `rust-src` (`MITTS_BUILD_STD_TOOLCHAIN`, default
/// `nightly`): rustc takes `-C panic=immediate-abort` and `-Z codegen-backend` only there,
/// and `immediate-abort` needs the standard library built with it (`-Z build-std`).
#[test]
fn immediate_abort_codegen_backend_and_trim_paths_reach_rustc_on_nightly() {
    let toolchain =
        std::env::var("MITTS_BUILD_STD_TOOLCHAIN").unwrap_or_else(|_| "nightly".to_string());
    let vv = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", &toolchain)
        .arg("-vV")
        .output();
    let vv = vv
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let host = vv.lines().find_map(|l| l.strip_prefix("host: "));
    let sysroot = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", &toolchain)
        .args(["--print", "sysroot"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let has_src = Path::new(&sysroot)
        .join("lib/rustlib/src/rust/library/Cargo.lock")
        .is_file();
    let (Some(host), true, true) = (
        host,
        vv.contains("-nightly") || vv.contains("-dev"),
        has_src,
    ) else {
        eprintln!("skipped: needs a nightly toolchain with rust-src");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = project(
        root,
        "[profile.release]\npanic = \"immediate-abort\"\ncodegen-backend = \"llvm\"\n\
         trim-paths = \"all\"\n",
        None,
    );
    let out = mitts(
        root,
        &dir,
        Some(&toolchain),
        &[
            "run",
            "--release",
            "-v",
            "-Z",
            "build-std",
            "--target",
            host,
        ],
    );
    assert_eq!(stdout(&out).lines().last(), Some("plain"));
    let err = String::from_utf8_lossy(&out.stderr);
    let app = err
        .lines()
        .find(|l| l.contains("--crate-name app "))
        .expect("the program's rustc command");
    for arg in [
        "panic=immediate-abort",
        "codegen-backend=llvm",
        "--remap-path-scope=all",
    ] {
        assert!(app.contains(arg), "{arg} missing: {app}");
    }
}

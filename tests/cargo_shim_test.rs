/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #336: `mitts shim` puts a `cargo` that is Mitts ahead of the real Cargo on PATH.
//! `cargo build` then builds with Mitts; `cargo --version` and `MITTS_CARGO_SHIM=off` go to
//! the real Cargo further down PATH; a PATH holding only shims ends with an error instead of
//! the shim starting itself forever.

#![cfg(any(unix, windows))]

#[cfg(unix)]
use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Output;
use tempfile::TempDir;

/// On Windows the shim is a hard link to the old executable after an upgrade. `mitts shim` took
/// it for a Cargo, and so did `--remove` (#420).
#[cfg(windows)]
#[test]
fn the_shim_of_another_version_is_replaced_and_removed() {
    let temp = TempDir::new().unwrap();
    let new = env!("CARGO_BIN_EXE_mitts");
    let old = temp.path().join("mitts.exe");
    // What follows the program in the file does not matter to Windows.
    let mut program = fs::read(new).unwrap();
    program.extend_from_slice(b"another version");
    fs::write(&old, &program).unwrap();
    let dir = temp.path().join("shim");
    let shim = |mitts: &std::path::Path, more: &[&str]| {
        let mut command = Command::new(mitts);
        let out = command
            .args(["shim", "--dir"])
            .arg(&dir)
            .args(more)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{more:?}\n{text}");
    };
    let size = || fs::metadata(dir.join("cargo.exe")).unwrap().len();
    shim(&old, &[]);
    assert_eq!(size(), program.len() as u64);
    shim(new.as_ref(), &[]);
    assert_eq!(size(), fs::metadata(new).unwrap().len());
    shim(&old, &[]);
    shim(new.as_ref(), &["--remove"]);
    assert!(!dir.join("cargo.exe").exists());
}

/// A stand-in for the real Cargo: records its arguments and prints them.
#[cfg(unix)]
fn fake_cargo(dir: &Path, log: &Path) {
    fs::create_dir_all(dir).unwrap();
    let script = dir.join("cargo");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\necho \"real cargo $@\"\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

/// `dirs`, then a directory with only `rustc` (the toolchain's own `bin` holds a `cargo`),
/// then the system directories.
#[cfg(unix)]
fn path_of(dirs: &[&Path], tools: &Path) -> OsString {
    if !tools.join("rustc").exists() {
        fs::create_dir_all(tools).unwrap();
        let rustc = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()).join("bin/rustc"))
            .unwrap();
        std::os::unix::fs::symlink(rustc, tools.join("rustc")).unwrap();
    }
    let mut all: Vec<PathBuf> = dirs.iter().map(|d| d.to_path_buf()).collect();
    all.push(tools.to_path_buf());
    all.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    std::env::join_paths(all).unwrap()
}

#[cfg(unix)]
fn run(program: &Path, args: &[&str], cwd: &Path, path: &OsString, env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", path)
        .env("CI", "true")
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("MITTS_CARGO_SHIM");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().expect("run")
}

#[cfg(unix)]
fn text(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[cfg(unix)]
#[test]
fn the_shim_builds_with_mitts_and_hands_version_queries_to_the_real_cargo() {
    let temp = TempDir::new().unwrap();
    let shim_dir = temp.path().join("shim");
    let real_dir = temp.path().join("real");
    let log = temp.path().join("real-cargo.log");
    fake_cargo(&real_dir, &log);
    let mitts = PathBuf::from(env!("CARGO_BIN_EXE_mitts"));
    let tools = temp.path().join("tools");
    let path = path_of(&[&shim_dir, &real_dir], &tools);

    let out = run(
        &mitts,
        &["shim", "--dir", shim_dir.to_str().unwrap()],
        temp.path(),
        &path,
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    let shim = shim_dir.join("cargo");
    assert!(shim.exists());

    let app = temp.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.rs"),
        "fn main() { println!(\"shimmed\"); }\n",
    )
    .unwrap();
    let cache = temp.path().join("cache");
    let cache_env = [("MITTS_CACHE_DIR", cache.to_str().unwrap())];

    let out = run(Path::new("cargo"), &["build"], &app, &path, &cache_env);
    assert!(
        out.status.success(),
        "cargo build via the shim failed:\n{}",
        text(&out)
    );
    assert!(app.join("target/debug/app").is_file(), "{}", text(&out));
    assert!(!log.exists(), "the real cargo ran for `cargo build`");

    let out = run(Path::new("cargo"), &["--version"], &app, &path, &[]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "real cargo --version"
    );

    let out = run(
        Path::new("cargo"),
        &["build"],
        &app,
        &path,
        &[("MITTS_CARGO_SHIM", "off")],
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("real cargo build"));

    // Only shims on PATH (unless the system has its own cargo): an error, not the shim
    // starting itself again and again.
    let system_cargo = ["/usr/local/bin/cargo", "/usr/bin/cargo", "/bin/cargo"]
        .iter()
        .any(|p| Path::new(p).exists());
    let second = temp.path().join("shim2");
    let out = run(
        &mitts,
        &["shim", "--dir", second.to_str().unwrap()],
        temp.path(),
        &path,
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    let only_shims = path_of(&[&shim_dir, &second], &tools);
    let out = run(Path::new("cargo"), &["-V"], &app, &only_shims, &[]);
    if !system_cargo {
        assert_eq!(out.status.code(), Some(101), "{}", text(&out));
        assert!(text(&out).contains("found no other `cargo` on PATH"));
    }

    let out = run(
        &mitts,
        &["shim", "--remove", "--dir", shim_dir.to_str().unwrap()],
        temp.path(),
        &path,
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(!shim.exists());
}

#[cfg(unix)]
#[test]
fn the_shim_does_not_replace_a_file_that_is_not_mitts() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("bin");
    fake_cargo(&dir, &temp.path().join("log"));
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["shim", "--dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not Mitts"));
    assert!(fs::read_to_string(dir.join("cargo"))
        .unwrap()
        .contains("real cargo"));
}

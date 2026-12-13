/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `lto = "off"` differs from `lto = false`: it also turns off rustc's local ThinLTO, and
//! Cargo passes `-C lto=off` to every target unit, libraries included, ahead of
//! `-C embed-bitcode=no` (issue 289). Under `false` or no setting Cargo passes only
//! `-C embed-bitcode=no`. The two settings never share a cache entry.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

/// One package with a library and a binary using it; `lto_line` goes into `[profile.dev]`.
/// Every rustc call is logged by a wrapper.
fn package(lto_line: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "Cargo.toml",
        &format!(
            "[package]\nname = \"ltoprobe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [profile.dev]\nopt-level = 1\n{lto_line}\n"
        ),
    );
    write("src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    write(
        "src/main.rs",
        "fn main() { println!(\"{}\", ltoprobe::answer()) }\n",
    );
    let log = root.join("rustc-calls.log");
    let wrapper = root.join("wrap.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    write(
        ".cargo/config.toml",
        &format!("[build]\nrustc-wrapper = \"{}\"\n", wrapper.display()),
    );
    dir
}

fn set_lto(dir: &Path, lto_line: &str) {
    let manifest = dir.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let head = text.split("[profile.dev]").next().unwrap();
    fs::write(
        manifest,
        format!("{head}[profile.dev]\nopt-level = 1\n{lto_line}\n"),
    )
    .unwrap();
}

fn mitts_build(dir: &Path, cache: &Path, target_dir: &str) -> Output {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .args([
            "build",
            "--offline",
            "--target-dir",
            target_dir,
            "--cache-dir",
        ])
        .arg(cache)
        .env("CARGO_HOME", dir.join("cargo-home"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_INCREMENTAL")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "mitts build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// rustc command lines for the library (`lib`) or the binary (`bin`), then the log is cleared.
fn take_calls(dir: &Path) -> (Vec<String>, Vec<String>) {
    let log = dir.join("rustc-calls.log");
    let text = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_file(&log);
    let calls: Vec<String> = text
        .lines()
        .filter(|line| line.contains("--crate-name ltoprobe "))
        .map(str::to_string)
        .collect();
    let (bin, lib) = calls
        .into_iter()
        .partition(|line| line.contains("--crate-type bin"));
    (lib, bin)
}

fn files_named(root: &Path, name: &str) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                files_named(&path, name)
            } else {
                usize::from(entry.file_name() == name)
            }
        })
        .sum()
}

#[test]
fn explicit_lto_off_reaches_the_library_and_the_binary() {
    let pkg = package("lto = \"off\"");
    let cache = TempDir::new().unwrap();
    mitts_build(pkg.path(), cache.path(), "out");
    let (lib, bin) = take_calls(pkg.path());
    assert_eq!((lib.len(), bin.len()), (1, 1), "{lib:?} {bin:?}");
    for call in lib.iter().chain(&bin) {
        assert!(
            call.contains("-C lto=off -C embed-bitcode=no"),
            "Cargo passes -C lto=off, then -C embed-bitcode=no: {call}"
        );
    }
    // Without the flag rustc ran local ThinLTO on the library and left this file behind.
    let incremental = pkg.path().join("out/debug/incremental");
    assert_eq!(files_named(&incremental, "thin-lto-past-keys.bin"), 0);
}

#[test]
fn lto_false_and_the_default_keep_embed_bitcode_no() {
    for line in ["lto = false", ""] {
        let pkg = package(line);
        let cache = TempDir::new().unwrap();
        mitts_build(pkg.path(), cache.path(), "out");
        let (lib, bin) = take_calls(pkg.path());
        assert_eq!((lib.len(), bin.len()), (1, 1), "{line}: {lib:?} {bin:?}");
        for call in lib.iter().chain(&bin) {
            assert!(call.contains("embed-bitcode=no"), "{line}: {call}");
            assert!(!call.contains("lto="), "{line}: no LTO flag: {call}");
        }
    }
}

#[test]
fn lto_off_and_lto_false_never_share_a_cache_entry() {
    // Incremental members are compiled in place; without it they go through the shared cache.
    let pkg = package("incremental = false\nlto = false");
    let cache = TempDir::new().unwrap();
    mitts_build(pkg.path(), cache.path(), "a");
    let _ = take_calls(pkg.path());

    // Same cache, fresh target directory: "off" must compile the library again, with the flag.
    set_lto(pkg.path(), "incremental = false\nlto = \"off\"");
    mitts_build(pkg.path(), cache.path(), "b");
    let (lib, _) = take_calls(pkg.path());
    assert_eq!(lib.len(), 1, "lto=off must not reuse the lto=false library");
    assert!(lib[0].contains("-C lto=off"), "{}", lib[0]);

    // The library's key: "off" carries a marker that keys from before the fix lack, so a
    // library cached without the flag is never restored into a build that passes it.
    let off = lib_key_flags(pkg.path());
    assert!(off.iter().any(|f| f == "LTO=off"), "{off:?}");
    assert!(off.iter().any(|f| f == "LTO_OFF_FLAG=1"), "{off:?}");
    set_lto(pkg.path(), "incremental = false\nlto = false");
    let fals = lib_key_flags(pkg.path());
    assert!(!fals.iter().any(|f| f.starts_with("LTO")), "{fals:?}");
}

fn lib_key_flags(dir: &Path) -> Vec<String> {
    use mitts::adapter::rust::key_flags::compute_unit_flags_with_ws;
    use mitts::adapter::rust::types::{BuildMode, PlannedCompilationUnit};
    let unit = PlannedCompilationUnit {
        package_id: "ltoprobe@0.1.0".to_string(),
        package_name: "ltoprobe".to_string(),
        version: "0.1.0".to_string(),
        target_name: "ltoprobe".to_string(),
        kind: "lib".to_string(),
        src_path: dir.join("src/lib.rs"),
        manifest_path: dir.join("Cargo.toml"),
        is_workspace: true,
        workspace_root: Some(dir.to_path_buf()),
        ..Default::default()
    };
    compute_unit_flags_with_ws(&unit, dir, &[], BuildMode::Build, false, Some(dir)).unwrap()
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A doctest program loads the shared libraries its crate links the way a test binary does:
//! Cargo gives rustdoc the same `LD_LIBRARY_PATH` / `DYLD_FALLBACK_LIBRARY_PATH` as the test
//! binaries, with every build script's search directory in it. eza's doctests on macOS
//! stopped at `Library not loaded: @rpath/libz.1.dylib` under Mitts while its test
//! binaries, linked against the same library, ran.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// `nat` builds `libforty` as a shared library in its OUT_DIR, with no rpath to find it
/// (on macOS its install name is `@rpath/libforty.dylib`, as Homebrew's libz is), links it
/// as `dylib`, and calls it from a doctest.
fn write_project(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"nat\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "extern \"C\" {\n    fn forty_two() -> i32;\n}\n\n\
         /// ```\n/// assert_eq!(nat::answer(), 42);\n/// ```\n\
         pub fn answer() -> i32 {\n    unsafe { forty_two() }\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("build.rs"),
        r#"use std::path::PathBuf;
use std::process::Command;
fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let src = out.join("forty.c");
    std::fs::write(&src, "int forty_two(void) { return 42; }\n").unwrap();
    let mut cc = Command::new("cc");
    cc.args(["-shared", "-fPIC", "-o"]);
    if cfg!(target_os = "macos") {
        cc.arg(out.join("libforty.dylib"));
        cc.arg("-Wl,-install_name,@rpath/libforty.dylib");
    } else {
        cc.arg(out.join("libforty.so"));
    }
    let status = cc.arg(&src).status().expect("cc");
    assert!(status.success(), "cc failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=forty");
    println!("cargo:rerun-if-changed=build.rs");
}
"#,
    )
    .unwrap();
}

#[test]
fn a_doctest_loads_a_dylib_found_by_its_build_script() {
    // The native library is built with `cc` as a unix shared object; on MSVC that `cc`
    // (MinGW's) produces nothing the MSVC linker takes.
    if cfg!(target_env = "msvc") || Command::new("cc").arg("--version").output().is_err() {
        eprintln!("no unix C toolchain on this host; skipping");
        return;
    }
    let cache = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    write_project(dir.path());

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["test", "--doc", "--manifest-path"])
        .arg(dir.path().join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(cache.path())
        .env("CI", "true")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("DYLD_FALLBACK_LIBRARY_PATH")
        .output()
        .expect("run mitts");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("1 passed"),
        "the doctest program finds libforty in nat's search directory:\n{text}"
    );
}

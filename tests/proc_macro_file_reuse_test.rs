/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! macOS scans a library file the first time it is loaded, about 150 ms each, and remembers the
//! result for that file. The proc macros of a build are therefore links to the store's objects,
//! the same files in every build. They were copies, and each `mitts check` that compiled a crate
//! with 20 proc macros spent 3 s on scans of files the previous build had already loaded.

#![cfg(target_os = "macos")]

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// The files of the per-build dependency directories named `lib<name>-*.dylib`.
fn dylibs(dir: &Path, name: &str, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let file = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            dylibs(&path, name, found);
        } else if file.starts_with(&format!("lib{name}-"))
            && file.ends_with(".dylib")
            && dir
                .file_name()
                .is_some_and(|d| d.to_string_lossy().starts_with("deps-"))
        {
            found.push(path);
        }
    }
}

#[test]
fn every_check_loads_a_proc_macro_from_the_same_file() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    // A registry crate, vendored: macros of the workspace have one place in `target/` anyway.
    let sum = "1".repeat(64);
    write(
        &root,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nmac = \"1\"\n\n[workspace]\n",
    );
    write(
        &root,
        "Cargo.lock",
        &format!(
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\
             dependencies = [\n \"mac\",\n]\n\n[[package]]\nname = \"mac\"\n\
             version = \"1.0.0\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\
             checksum = \"{sum}\"\n"
        ),
    );
    write(
        &root,
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with = \"vendored\"\n\n\
         [source.vendored]\ndirectory = \"../vendor\"\n",
    );
    write(
        temp.path(),
        "vendor/mac/Cargo.toml",
        "[package]\nname = \"mac\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n\
         [lib]\nproc-macro = true\n",
    );
    write(
        temp.path(),
        "vendor/mac/.cargo-checksum.json",
        &format!("{{\"files\":{{}},\"package\":\"{sum}\"}}"),
    );
    write(
        temp.path(),
        "vendor/mac/src/lib.rs",
        "#[proc_macro]\npub fn n(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    \
         \"7\".parse().unwrap()\n}\n",
    );
    // The cache is given as a relative path: a link must not depend on the working directory.
    let check = |value: &str| {
        write(
            &root,
            "src/main.rs",
            &format!("fn main() {{ println!(\"{{}}\", mac::n!() + {value}) }}\n"),
        );
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&root)
            .args(["check", "--offline", "--cache-dir", "../cache"])
            .env_remove("MITTS_CACHE_DIR")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let mut found = Vec::new();
        for store in [temp.path().join("cache"), root.join("target")] {
            dylibs(&store, "mac", &mut found);
        }
        let mut files: Vec<_> = found
            .iter()
            .map(|path| fs::metadata(path).map(|m| (m.dev(), m.ino())).unwrap())
            .collect();
        files.sort_unstable();
        files.dedup();
        files
    };
    let before = check("0");
    let after = check("1");
    assert_eq!(before.len(), 1, "one file for the macro");
    assert_eq!(after, before, "the second check loads the same file");
}

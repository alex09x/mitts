/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 325: `-Z build-std` builds the standard library from the toolchain's `rust-src`,
//! as Cargo does; the shared cache keeps it for other projects.
//!
//! Needs a nightly toolchain with `rust-src` (`support/nightly.rs`) and the network for the
//! library's crates.io dependencies.

#[path = "support/nightly.rs"]
mod nightly;

use nightly::{nightly, Nightly};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn project(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .unwrap();
    fs::write(
        dir.join("src/main.rs"),
        "fn main() { println!(\"{}\", std::env::args().count()); }\n",
    )
    .unwrap();
    dir
}

fn mitts(root: &Path, nightly: &Nightly, dir: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", &nightly.toolchain)
        .env("PATH", nightly.path())
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("CARGO_HOME", root.join("cargo-home"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_TARGET")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn compiled(out: &Output) -> usize {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter_map(|l| l.split("compiled=").nth(1))
        .filter_map(|r| r.split_whitespace().next()?.parse().ok())
        .next_back()
        .expect("stats line")
}

fn libs(deps: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(deps)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".rlib"))
        .map(|n| {
            let stem = n.trim_start_matches("lib").trim_end_matches(".rlib");
            stem.rsplit_once('-')
                .map_or(stem, |(name, _)| name)
                .to_string()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn the_standard_library_is_built_from_source_and_shared_through_the_cache() {
    let Some(nightly) = nightly("-Z") else {
        return;
    };
    let host = nightly.host.clone();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mitts = |dir: &Path, args: &[&str]| mitts(root, &nightly, dir, args);
    let exe = std::env::consts::EXE_SUFFIX;

    // `-Z build-std` on the command line, with a relative target directory.
    let a = project(root, "a");
    let first = mitts(
        &a,
        &[
            "build",
            "-Z",
            "build-std",
            "--target",
            &host,
            "--target-dir",
            "out",
        ],
    );
    let deps = a.join("out").join(&host).join("debug/deps");
    let built = libs(&deps);
    for name in [
        "core",
        "alloc",
        "std",
        "compiler_builtins",
        "panic_unwind",
        "proc_macro",
    ] {
        assert!(
            built.iter().any(|n| n == name),
            "{name} missing from {built:?}"
        );
    }
    assert!(compiled(&first) > 10, "the library compiles");
    let run = Command::new(a.join("out").join(&host).join(format!("debug/a{exe}")))
        .arg("x")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "2");

    // Another project with the same cache: only its own crate compiles.
    let b = project(root, "b");
    let other = mitts(&b, &["build", "-Z", "build-std", "--target", &host]);
    assert_eq!(
        compiled(&other),
        1,
        "{}",
        String::from_utf8_lossy(&other.stderr)
    );

    // `[unstable] build-std` from the Cargo configuration, as Cargo reads it.
    let c = project(root, "c");
    fs::create_dir_all(c.join(".cargo")).unwrap();
    fs::write(
        c.join(".cargo/config.toml"),
        "[unstable]\nbuild-std = [\"core\", \"alloc\", \"std\"]\n",
    )
    .unwrap();
    let configured = mitts(&c, &["build", "--target", &host]);
    assert_eq!(compiled(&configured), 1);
    assert!(libs(&c.join("target").join(&host).join("debug/deps"))
        .iter()
        .any(|n| n == "core"));

    // The same in a directory above the project, and from one inside of it (issue 440).
    let outer = root.join("outer");
    fs::create_dir_all(outer.join(".cargo")).unwrap();
    fs::copy(
        c.join(".cargo/config.toml"),
        outer.join(".cargo/config.toml"),
    )
    .unwrap();
    let inner = project(&outer, "inner");
    let configured = mitts(&inner.join("src"), &["build", "--target", &host]);
    assert_eq!(compiled(&configured), 1);
    let built = libs(&inner.join("target").join(&host).join("debug/deps"));
    assert!(built.iter().any(|name| name == "core"), "{built:?}");

    // `core,alloc` only: no std, as Cargo.
    let n = root.join("n");
    fs::create_dir_all(n.join("src")).unwrap();
    fs::write(
        n.join("Cargo.toml"),
        "[package]\nname = \"n\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        n.join("src/lib.rs"),
        "#![no_std]\nextern crate alloc;\npub fn v() -> alloc::vec::Vec<u8> { alloc::vec![1] }\n",
    )
    .unwrap();
    mitts(
        &n,
        &["build", "-Z", "build-std=core,alloc", "--target", &host],
    );
    let no_std = libs(&n.join("target").join(&host).join("debug/deps"));
    assert!(no_std.iter().any(|x| x == "alloc"), "{no_std:?}");
    assert!(!no_std.iter().any(|x| x == "std"), "{no_std:?}");
}

/// Issue 354: cargo-nextest reads `cargo metadata` and failed on an edge from the package to
/// `alloc` that no declaration names. Cargo leaves the standard library out of the metadata.
#[test]
fn metadata_leaves_the_standard_library_out() {
    let Some(nightly) = nightly("-Z") else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = project(root, "a");
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["metadata", "--format-version", "1"])
        .current_dir(&a)
        .env("CARGO_UNSTABLE_BUILD_STD", "std")
        .env("RUSTUP_TOOLCHAIN", &nightly.toolchain)
        .env("PATH", nightly.path())
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("CARGO_HOME", root.join("cargo-home"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<&str> = doc["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(names, ["a"]);
    let nodes = doc["resolve"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["deps"], serde_json::json!([]), "{}", nodes[0]);
}

#[test]
fn an_unsupported_unstable_flag_names_what_is_supported() {
    let tmp = tempfile::tempdir().unwrap();
    let a = project(tmp.path(), "a");
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["build", "-Z", "sbom"])
        .current_dir(&a)
        .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(101));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("`-Z sbom`") && err.contains("build-std"),
        "{err}"
    );
}

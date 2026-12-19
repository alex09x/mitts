/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 338: a build-dependency goes to the build script alone, as in Cargo. The library
//! of the same package used to get `--extern helper=…` too. A doc link naming it
//! (`//! [`helper`]`) makes rustc load that host-built crate, and under `-Z build-std` its
//! std clashed with the rebuilt one ("duplicate diagnostic item in crate `std`").

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// `demo` (a library with a build script) build-depends on `helper` and names it in a doc link.
fn fixture(root: &Path) -> std::path::PathBuf {
    let helper = root.join("helper");
    fs::create_dir_all(helper.join("src")).unwrap();
    fs::write(
        helper.join("Cargo.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(helper.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    let demo = root.join("demo");
    fs::create_dir_all(demo.join("src")).unwrap();
    fs::write(
        demo.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
         [build-dependencies]\nhelper = { path = \"../helper\" }\n",
    )
    .unwrap();
    fs::write(
        demo.join("build.rs"),
        "fn main() { println!(\"cargo:rustc-env=ANSWER={}\", helper::answer()); }\n",
    )
    .unwrap();
    fs::write(
        demo.join("src/lib.rs"),
        "//! [`helper`]\npub fn answer() -> &'static str { env!(\"ANSWER\") }\n",
    )
    .unwrap();
    demo
}

fn mitts(root: &Path, dir: &Path, toolchain: Option<&str>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.args(args)
        .current_dir(dir)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_TARGET");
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

/// The rustc command lines Mitts printed for `--crate-name <name>`.
fn commands_for(out: &Output, name: &str) -> Vec<String> {
    let needle = format!("--crate-name {name} ");
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter(|l| l.contains(&needle))
        .map(str::to_string)
        .collect()
}

#[test]
fn a_build_dependency_reaches_the_build_script_only() {
    let tmp = tempfile::tempdir().unwrap();
    let demo = fixture(tmp.path());
    let out = mitts(tmp.path(), &demo, None, &["build", "-v"]);
    let lib = commands_for(&out, "demo");
    assert_eq!(lib.len(), 1, "{lib:?}");
    assert!(!lib[0].contains("helper="), "{}", lib[0]);
    let script = commands_for(&out, "build_script_build");
    // `-v` quotes an argument holding a Windows path: `--extern 'helper=C:\…'`.
    assert!(
        script
            .iter()
            .any(|c| c.contains("--extern helper=") || c.contains("--extern 'helper=")),
        "{script:?}"
    );
}

/// The issue's reproducer: `-Z build-std` with an explicit target, release profile.
/// Needs a nightly toolchain with `rust-src` (`MITTS_BUILD_STD_TOOLCHAIN`, default
/// `nightly`) and the network for the standard library's crates.io dependencies.
#[test]
fn a_doc_link_to_a_build_dependency_builds_with_std_from_source() {
    let toolchain =
        std::env::var("MITTS_BUILD_STD_TOOLCHAIN").unwrap_or_else(|_| "nightly".to_string());
    let Ok(vv) = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", &toolchain)
        .args(["-vV"])
        .output()
    else {
        return;
    };
    let vv = String::from_utf8_lossy(&vv.stdout).to_string();
    let Some(host) = vv.lines().find_map(|l| l.strip_prefix("host: ")) else {
        eprintln!("skipped: no {toolchain} toolchain");
        return;
    };
    let sysroot = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", &toolchain)
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    let sysroot = String::from_utf8_lossy(&sysroot.stdout).trim().to_string();
    let has_src = Path::new(&sysroot)
        .join("lib/rustlib/src/rust/library/Cargo.lock")
        .is_file();
    if !(vv.contains("-nightly") || vv.contains("-dev")) || !has_src {
        eprintln!("skipped: needs a nightly toolchain with rust-src");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let demo = fixture(tmp.path());
    mitts(
        tmp.path(),
        &demo,
        Some(&toolchain),
        &["build", "--release", "-Z", "build-std", "--target", host],
    );
}

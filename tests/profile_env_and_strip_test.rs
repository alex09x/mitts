/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `CARGO_PROFILE_RELEASE_LTO=false` turns off the manifest's `lto = "thin"`: it was read as
//! "not set", and the build did ThinLTO anyway. And a program without debug info of its own is
//! linked with `-C strip=debuginfo`, as Cargo does, so the debug sections of the precompiled
//! standard library do not stay in it (issue 384).

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// A package with a build script, a library and a binary; `profiles` ends its manifest. Every
/// rustc call is logged by a wrapper.
fn package(profiles: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    let manifest = format!(
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{profiles}"
    );
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(root.join("build.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"{}\", probe::answer()) }\n",
    )
    .unwrap();
    let wrapper = root.join("wrap.sh");
    let log = root.join("calls.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec \"$@\"\n",
        log.display()
    );
    fs::write(&wrapper, script).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!("[build]\nrustc-wrapper = \"{}\"\n", wrapper.display());
    fs::write(root.join(".cargo/config.toml"), config).unwrap();
    dir
}

struct Calls {
    build_script: String,
    lib: String,
    bin: String,
}

fn build(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Calls {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.current_dir(dir).args(["build", "--offline"]).args(args);
    cmd.arg("--cache-dir").arg(dir.join("cache"));
    for name in [
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_PROFILE_RELEASE_LTO",
        "CARGO_PROFILE_RELEASE_DEBUG",
        "CARGO_PROFILE_RELEASE_STRIP",
    ] {
        cmd.env_remove(name);
    }
    cmd.env("CARGO_HOME", dir.join("cargo-home"));
    let output = cmd.envs(envs.iter().copied()).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let log = fs::read_to_string(dir.join("calls.log")).unwrap();
    let call = |what: &str, wanted: &dyn Fn(&str) -> bool| {
        let found = log.lines().find(|line| wanted(line));
        found
            .unwrap_or_else(|| panic!("no rustc call for the {what}:\n{log}"))
            .to_string()
    };
    Calls {
        build_script: call("build script", &|l| {
            l.contains("--crate-name build_script_build ")
        }),
        lib: call("library", &|l| {
            l.contains("--crate-name probe ") && !l.contains("--crate-type bin")
        }),
        bin: call("binary", &|l| {
            l.contains("--crate-name probe ") && l.contains("--crate-type bin")
        }),
    }
}

const THIN: &str = "[profile.release]\nlto = \"thin\"\n";

#[test]
fn lto_false_in_the_environment_turns_off_the_manifests_lto() {
    for off in ["false", "off"] {
        let pkg = package(THIN);
        let calls = build(
            pkg.path(),
            &["--release"],
            &[("CARGO_PROFILE_RELEASE_LTO", off)],
        );
        for call in [&calls.lib, &calls.bin] {
            assert!(call.contains("embed-bitcode=no"), "{off}: {call}");
            assert!(!call.contains("lto=thin"), "{off}: {call}");
            assert_eq!(call.contains("lto=off"), off == "off", "{off}: {call}");
        }
    }
}

#[test]
fn lto_in_the_environment_replaces_the_manifests_and_without_it_the_manifest_decides() {
    let pkg = package(THIN);
    let calls = build(pkg.path(), &["--release"], &[]);
    assert!(calls.bin.contains("lto=thin"), "{}", calls.bin);

    let pkg = package(THIN);
    let config = ["--release", "--config", "profile.release.lto=false"];
    let calls = build(pkg.path(), &config, &[]);
    assert!(!calls.bin.contains("lto=thin"), "{}", calls.bin);
    assert!(calls.lib.contains("embed-bitcode=no"), "{}", calls.lib);

    let pkg = package("[profile.release]\nlto = false\n");
    let fat = [("CARGO_PROFILE_RELEASE_LTO", "true")];
    let calls = build(pkg.path(), &["--release"], &fat);
    let bin = &calls.bin;
    assert!(bin.contains("-C lto") && !bin.contains("lto=thin"), "{bin}");
}

#[test]
fn a_program_without_debug_info_is_stripped_of_the_std_debug_sections() {
    let pkg = package("");
    let calls = build(pkg.path(), &["--release"], &[]);
    assert!(calls.bin.contains("strip=debuginfo"), "{}", calls.bin);
    // Nobody ships a build script, and its cache entry stays the one of earlier versions.
    let script = &calls.build_script;
    assert!(!script.contains("strip="), "{script}");
}

#[test]
fn debug_info_or_a_strip_setting_turns_the_default_off() {
    for (args, profiles) in [
        (&["--release"][..], "[profile.release]\ndebug = 1\n"),
        (&["--release"][..], "[profile.release]\nstrip = \"none\"\n"),
        (
            &["--release"][..],
            "[profile.release.package.\"*\"]\ndebug = true\n",
        ),
        (&[][..], ""),
    ] {
        let pkg = package(profiles);
        let calls = build(pkg.path(), args, &[]);
        let bin = &calls.bin;
        assert!(!bin.contains("strip=debuginfo"), "{profiles}: {bin}");
    }
    let pkg = package("[profile.release]\nstrip = true\n");
    let calls = build(pkg.path(), &["--release"], &[]);
    assert!(calls.bin.contains("strip=symbols"), "{}", calls.bin);
}

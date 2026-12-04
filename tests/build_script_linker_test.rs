/*
 * Mitts Build — the linker and flags a build script is compiled with (#213)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! As under Cargo, a build script is linked with `target.<host>.linker`, and without
//! `--target` it also gets RUSTFLAGS, whose `-C linker` then wins; with `--target` it gets
//! the host linker and no RUSTFLAGS. `gcc` and `clang` are stand-in scripts that record
//! their name and run `cc`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write_file(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn host() -> String {
    let out = Command::new("rustc")
        .arg("-vV")
        .output()
        .expect("rustc -vV");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .expect("host line")
        .trim()
        .to_string()
}

/// A binary with a build script; the config names `gcc` for the host. The stand-ins log
/// `<name> script` when they link the build script and `<name> bin` otherwise.
fn project() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(
        root.join("p/Cargo.toml"),
        "[package]\nname = \"bs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(root.join("p/src/main.rs"), "fn main() {}\n");
    write_file(root.join("p/build.rs"), "fn main() {}\n");
    write_file(
        root.join("p/.cargo/config.toml"),
        &format!("[target.{}]\nlinker = \"gcc\"\n", host()),
    );
    let log = root.join("linked.log");
    for name in ["gcc", "clang"] {
        let script = root.join("bin").join(name);
        write_file(
            &script,
            &format!(
                "#!/bin/sh\n[ \"$1\" = \"--version\" ] && exec cc \"$@\"\n\
                 case \"$*\" in *build_script_build*) what=script;; *) what=bin;; esac\n\
                 echo \"{name} $what\" >> '{}'\nexec cc \"$@\"\n",
                log.display()
            ),
        );
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    temp
}

/// Builds with a fresh cache (a restored script is not linked) and returns the sorted
/// `<linker> <script|bin>` lines.
fn build(temp: &TempDir, rustflags: Option<&str>, target: Option<&str>) -> Vec<String> {
    let root = temp.path();
    let _ = fs::remove_file(root.join("linked.log"));
    let _ = fs::remove_dir_all(root.join("target"));
    let path = format!(
        "{}:{}",
        root.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.args(["build", "--cache-dir"])
        .arg(root.join(format!("mitts-cache-{run}")))
        .current_dir(root.join("p"))
        .env("PATH", path)
        .env("RUSTC_WRAPPER", "")
        .env("MITTS_FAST_LOCK", "0")
        .env("CARGO_TARGET_DIR", root.join("target"))
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .env_remove("MITTS_LINK_TIMING");
    if let Some(flags) = rustflags {
        cmd.env("RUSTFLAGS", flags);
    }
    if let Some(target) = target {
        cmd.args(["--target", target]);
    }
    let out = cmd.output().expect("run Mitts");
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut lines: Vec<String> = fs::read_to_string(root.join("linked.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    lines.sort();
    lines
}

#[test]
fn without_target_the_build_script_gets_the_host_linker_and_rustflags() {
    let temp = project();
    assert_eq!(build(&temp, None, None), ["gcc bin", "gcc script"]);
    assert_eq!(
        build(&temp, Some("-C linker=clang"), None),
        ["clang bin", "clang script"]
    );
}

#[test]
fn with_target_the_build_script_gets_the_host_linker_and_no_rustflags() {
    let temp = project();
    let host = host();
    assert_eq!(
        build(&temp, Some("-C linker=clang"), Some(&host)),
        ["clang bin", "gcc script"]
    );
}

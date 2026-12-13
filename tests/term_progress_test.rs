/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Build progress reported to the terminal emulator (OSC 9;4), as Cargo reports it: on a
//! terminal that supports it or when `term.progress.term-integration` says so, never under
//! CI, in the error state after a failed unit, and removed at the end. `mitts build` runs
//! with stderr on a pseudo-terminal so it draws its progress bar.

#![cfg(unix)]

use std::fs;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

const START: &str = "\x1b]9;4;3;\x1b\\";
const DONE: &str = "\x1b]9;4;1;100\x1b\\";
const FAILED: &str = "\x1b]9;4;2;";
const REMOVE: &str = "\x1b]9;4;0;\x1b\\";
const ANY: &str = "\x1b]9;4;";

/// Every variable the terminal detection reads.
const DETECTION_VARS: &[&str] = &[
    "TERM_FEATURES",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "WT_SESSION",
    "ConEmuANSI",
    "PTYXIS_VERSION",
    "KONSOLE_VERSION",
    "CI",
    "TF_BUILD",
    "CARGO_TERM_PROGRESS_WHEN",
    "CARGO_TERM_PROGRESS_TERM_INTEGRATION",
];

fn package(lib_rs: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"osc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rs"), lib_rs).unwrap();
    dir
}

/// Opens a pseudo-terminal: (master, slave) file descriptors.
fn open_pty() -> (i32, i32) {
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0, "posix_openpt");
        assert_eq!(libc::grantpt(master), 0);
        assert_eq!(libc::unlockpt(master), 0);
        let name = libc::ptsname(master);
        assert!(!name.is_null());
        let slave = libc::open(name, libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0, "open slave");
        (master, slave)
    }
}

/// Runs `mitts build` with stdin and stderr on a terminal; returns (success, stderr bytes).
fn build_on_terminal(dir: &Path, env: &[(&str, &str)]) -> (bool, String) {
    let cache = TempDir::new().unwrap();
    let (master, slave) = open_pty();
    let (stdin, stderr) = unsafe {
        (
            Stdio::from(std::fs::File::from_raw_fd(libc::dup(slave))),
            Stdio::from(std::fs::File::from_raw_fd(slave)),
        )
    };
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.current_dir(dir)
        .args(["build", "--offline", "--cache-dir"])
        .arg(cache.path())
        .env("CARGO_HOME", dir.join("cargo-home"))
        .env("TERM", "xterm-256color")
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(stderr);
    for var in DETECTION_VARS {
        cmd.env_remove(var);
    }
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = cmd.spawn().unwrap();
    // The child holds the only copies of the slave now: reading the master ends (EIO on
    // Linux, EOF elsewhere) once it exits.
    drop(cmd);
    let reader = std::thread::spawn(move || {
        let mut master = unsafe { std::fs::File::from_raw_fd(master) };
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
        }
        out
    });
    let status = child.wait().unwrap();
    let out = reader.join().unwrap();
    (status.success(), String::from_utf8_lossy(&out).into_owned())
}

fn shown(out: &str) -> String {
    out.replace('\x1b', "\\e")
}

#[test]
fn a_supporting_terminal_gets_start_percent_and_removal() {
    let pkg = package("pub fn answer() -> u32 { 42 }\n");
    let (ok, out) = build_on_terminal(pkg.path(), &[("WT_SESSION", "1")]);
    assert!(ok, "{}", shown(&out));
    let (start, done, remove) = (out.find(START), out.rfind(DONE), out.rfind(REMOVE));
    assert!(
        start.is_some() && done.is_some() && remove.is_some(),
        "{}",
        shown(&out)
    );
    assert!(start < done && done < remove, "{}", shown(&out));
    assert!(
        !out[remove.unwrap() + REMOVE.len()..].contains(ANY),
        "nothing after the removal: {}",
        shown(&out)
    );
    assert!(!out.contains(FAILED), "{}", shown(&out));
}

#[test]
fn the_config_key_and_ci_turn_it_off_and_on() {
    let pkg = package("pub fn answer() -> u32 { 42 }\n");
    for (env, expected) in [
        (vec![], false),
        (vec![("CARGO_TERM_PROGRESS_TERM_INTEGRATION", "true")], true),
        (
            vec![
                ("WT_SESSION", "1"),
                ("CARGO_TERM_PROGRESS_TERM_INTEGRATION", "false"),
            ],
            false,
        ),
        (vec![("WT_SESSION", "1"), ("CI", "true")], false),
        (vec![("TERM_PROGRAM", "ghostty")], true),
    ] {
        let (ok, out) = build_on_terminal(pkg.path(), &env);
        assert!(ok, "{env:?}: {}", shown(&out));
        assert_eq!(out.contains(ANY), expected, "{env:?}: {}", shown(&out));
        let _ = fs::remove_dir_all(pkg.path().join("target"));
    }
}

#[test]
fn a_failed_unit_turns_red_and_is_still_removed() {
    let pkg = package("pub fn answer() -> u32 { \"not a number\" }\n");
    let (ok, out) = build_on_terminal(pkg.path(), &[("WT_SESSION", "1")]);
    assert!(!ok, "{}", shown(&out));
    let failed = out.find(FAILED);
    assert!(failed.is_some(), "{}", shown(&out));
    assert!(out.rfind(REMOVE) > failed, "{}", shown(&out));
}

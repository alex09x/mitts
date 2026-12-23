/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts` called from a build script while the outer build has no job to spare.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn package(dir: &Path, name: &str, rest: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let manifest =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}");
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
}

/// `cargo build -j1` holds the only token while its build script runs. The crates `a` and `b`
/// could be compiled at once: one of them had the place of the `mitts` process, the other
/// waited for a token that never came.
#[test]
fn crates_take_turns_when_the_job_server_has_no_token() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("app");
    package(
        &project,
        "app",
        "[dependencies]\na = { path = \"a\" }\nb = { path = \"b\" }\n[workspace]\n",
    );
    package(&project.join("a"), "a", "");
    package(&project.join("b"), "b", "");
    let fifo = temp.path().join("pool");
    let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let server = fs::OpenOptions::new().read(true).write(true).open(&fifo);
    let _server = server.unwrap();

    for command in ["build", "doc"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args([command, "-j4", "--offline"])
            .current_dir(&project)
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env(
                "CARGO_MAKEFLAGS",
                format!("--jobserver-auth=fifo:{}", fifo.display()),
            )
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let begun = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if begun.elapsed() > Duration::from_secs(120) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("mitts {command} does not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "mitts {command}: {status}");
    }
}

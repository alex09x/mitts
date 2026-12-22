/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Commands started together in one checkout can compile one crate at the same time. rustc reads
//! the last incremental session in place and removes the older ones when it ends, so the second
//! compiler took away files the first had yet to copy: "unable to copy ... No such file or
//! directory" (issue 394). Only one of them uses the session now.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A package whose rustc runs through a wrapper. The wrapper logs the command to `$CALLS`; with
/// `$HOLD` set it says that the library's compile has begun and waits for the word to go on.
fn package(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    let manifest = "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
    let wrapper = root.join("wrap.sh");
    fs::write(
        &wrapper,
        "#!/bin/sh\ncase \"$*\" in *'--crate-name shared '*)\n  \
         printf '%s\\n' \"$*\" >> \"$CALLS\"\n  if [ -n \"$HOLD\" ]; then\n    \
         : > \"$HOLD.begun\"\n    \
         i=0; while [ ! -e \"$HOLD.go\" ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\n  \
         fi;;\nesac\nexec \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
}

fn start(temp: &Path, calls: &Path, hold: Option<&Path>) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.current_dir(temp.join("ws"))
        .args(["build", "--offline", "--cache-dir"])
        .arg(temp.join("cache"))
        .env("CALLS", calls)
        .env("HOLD", hold.unwrap_or(Path::new("")))
        .env("RUSTC_WRAPPER", temp.join("ws/wrap.sh"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for name in [
        "MITTS_CACHE_DIR",
        "CARGO_INCREMENTAL",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTFLAGS",
    ] {
        cmd.env_remove(name);
    }
    cmd.spawn().unwrap()
}

fn finish(child: Child) {
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
}

/// The session directory of the only rustc call in `calls`, if it got one.
fn session(calls: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(calls).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "one compile of the library:\n{text}"
    );
    let mut args = text.split_whitespace();
    args.find_map(|arg| arg.strip_prefix("incremental="))
        .map(PathBuf::from)
}

#[test]
fn a_crate_compiled_by_two_commands_at_once_has_one_user_of_its_session() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    package(&dir.join("ws"));
    let hold = dir.join("hold");
    let first = start(dir, &dir.join("first"), Some(&hold));
    let began = Instant::now();
    while !dir.join("hold.begun").exists() {
        assert!(began.elapsed() < Duration::from_secs(60), "never began");
        std::thread::sleep(Duration::from_millis(20));
    }
    finish(start(dir, &dir.join("second"), None));
    fs::write(dir.join("hold.go"), "").unwrap();
    finish(first);

    let used = session(&dir.join("first"));
    assert!(used.is_some(), "the first command compiles incrementally");
    assert_eq!(session(&dir.join("second")), None, "it is in use");

    // Alone again, after an edit: the session of the first command.
    fs::write(dir.join("ws/src/lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
    finish(start(dir, &dir.join("third"), None));
    assert_eq!(session(&dir.join("third")), used);
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A build that reaches its link step after Mitts was reinstalled over the running
//! executable still links. Mitts passes itself to rustc as the linker wrapper; on Linux the
//! path of a replaced executable reads `.../mitts (deleted)`, and rustc stopped with
//! "linker `.../mitts (deleted)` not found" (#266).

#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn write_project(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"upgraded\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n",
    )
    .unwrap();
    fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    // The build script holds the build until the test has replaced Mitts.
    fs::write(
        dir.join("build.rs"),
        r#"use std::path::Path;
fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::write(dir.join("waiting"), "").unwrap();
    let start = std::time::Instant::now();
    while !dir.join("go").exists() && start.elapsed().as_secs() < 120 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
"#,
    )
    .unwrap();
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(300),
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_build_links_after_mitts_was_replaced_under_it() {
    let tmp = TempDir::new().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let installed = bin.join("mitts");
    fs::copy(env!("CARGO_BIN_EXE_mitts"), &installed).unwrap();
    let project = tmp.path().join("project");
    write_project(&project);

    let build = Command::new(&installed)
        .args(["build", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(tmp.path().join("cache"))
        .env("CI", "true")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("MITTS_LINK_TIMING")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start mitts");

    // Reinstall the way an installer does: a new file renamed over the old one.
    wait_for(&project.join("waiting"));
    let staged = bin.join(".mitts-new");
    fs::copy(env!("CARGO_BIN_EXE_mitts"), &staged).unwrap();
    fs::rename(&staged, &installed).unwrap();
    fs::write(project.join("go"), "").unwrap();

    let out = build.wait_with_output().unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "the binary links with the reinstalled Mitts as its linker wrapper:\n{text}"
    );
    assert!(project.join("target/debug/upgraded").is_file(), "{text}");
}

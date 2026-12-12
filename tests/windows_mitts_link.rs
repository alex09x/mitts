/*
 * Mitts Build — Windows x64 Mitts Link integration
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[path = "support/windows_mitts_link_debug.rs"]
mod windows_mitts_link_debug;
#[path = "support/windows_mitts_link_dll.rs"]
mod windows_mitts_link_dll;

#[test]
fn builds_and_runs_a_threaded_rust_program_with_mitts_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let driver = Path::new(env!("CARGO_BIN_EXE_mitts"));
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/mitts-link/Cargo.toml");
    let sidecar_target = root.join("linker-target");
    let cache = root.join("cache");
    let output = Command::new(driver)
        .args(["build", "--release", "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(&sidecar_target)
        .arg("--cache-dir")
        .arg(&cache)
        .output()
        .unwrap();
    success(output);
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let mitts = bin.join("mitts.exe");
    fs::copy(driver, &mitts).unwrap();
    fs::copy(
        sidecar_target.join("release/mitts-link.exe"),
        bin.join("mitts-link.exe"),
    )
    .unwrap();
    windows_mitts_link_dll::check(&bin.join("mitts-link.exe"), root);
    let project = root.join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"windows-link-test\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[profile.release]\ndebug = false\n",
    ).unwrap();
    fs::write(
        project.join("src/main.rs"),
        r#"
        use std::cell::Cell;
        thread_local! { static VALUE: Cell<u32> = const { Cell::new(21) }; }
        fn main() {
            let result = std::thread::spawn(|| VALUE.with(|value| {
                value.set(value.get() * 2);
                value.get()
            })).join().unwrap();
            assert_eq!(VALUE.with(Cell::get), 21);
            println!("Windows Mitts Link: {result}");
        }
    "#,
    )
    .unwrap();
    let output = Command::new(&mitts)
        .current_dir(&project)
        .args(["run", "--release", "--linker=mitts", "--cache-dir"])
        .arg(&cache)
        .env("RUSTFLAGS", "-C link-arg=/DEBUG:NONE")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    let output = success(output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Windows Mitts Link: 42"));
    let debug_target = root.join("debug-target");
    let output = Command::new(&mitts)
        .current_dir(&project)
        .args(["run", "--release", "--linker=mitts", "--cache-dir"])
        .arg(&cache)
        .arg("--target-dir")
        .arg(&debug_target)
        .env("RUSTFLAGS", "-C debuginfo=1")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    let output = success(output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Windows Mitts Link: 42"));
    windows_mitts_link_debug::check(&debug_target.join("release/windows-link-test.exe"));
    let repeat = Command::new(&mitts)
        .current_dir(&project)
        .args(["run", "-v", "--release", "--linker=mitts", "--cache-dir"])
        .arg(&cache)
        .arg("--target-dir")
        .arg(&debug_target)
        .env("MITTS_FAST_LOCK", "1")
        .env("RUSTFLAGS", "-C debuginfo=1")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    let repeat = success(repeat);
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&repeat.stdout),
        String::from_utf8_lossy(&repeat.stderr)
    );
    assert!(
        log.contains("[mitts::compile] package=windows-link-test"),
        "{log}"
    );
    assert!(!log.contains("fast_lock=1"), "{log}");

    // Exercise a real multi-dependency project after the small diagnostic fixture.
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let real_target = root.join("real-mitts-target");
    let output = Command::new(&mitts)
        .current_dir(source)
        .args([
            "build",
            "-vv",
            "--release",
            "--locked",
            "--bin",
            "mitts",
            "--linker=mitts",
            "--cache-dir",
        ])
        .arg(&cache)
        .arg("--target-dir")
        .arg(&real_target)
        .env("RUSTFLAGS", "-C link-arg=/DEBUG:NONE")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr
            .lines()
            .filter(|line| line.contains("--crate-name ring "))
        {
            let mut selected = Vec::new();
            for key in [
                "CARGO_PKG_NAME",
                "CARGO_PKG_VERSION",
                "CARGO_PKG_VERSION_MAJOR",
                "CARGO_PKG_VERSION_MINOR",
                "CARGO_PKG_VERSION_PATCH",
                "CARGO_PKG_VERSION_PRE",
            ] {
                let prefix = format!("{key}=");
                if let Some(token) = line
                    .split_whitespace()
                    .find(|token| token.starts_with(&prefix))
                {
                    let value = token[prefix.len()..].trim_matches(['\'', '"']);
                    if value
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
                    {
                        selected.push(format!("{key}={value}"));
                    }
                }
            }
            if !selected.is_empty() {
                eprintln!("ring rustc package environment: {}", selected.join(" "));
            }
        }
        for line in stderr
            .lines()
            .filter_map(|line| line.split_once("mitts-link: ").map(|(_, tail)| tail))
            .take(3)
        {
            let safe = line
                .chars()
                .take_while(|ch| {
                    ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | ':' | '(' | ')' | '.')
                })
                .take(256)
                .collect::<String>();
            eprintln!("mitts-link failure: {safe}");
        }
        let deps = real_target.join("release/deps");
        if let Ok(entries) = fs::read_dir(deps) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("libring-") && name.ends_with(".rlib") {
                    if let Ok(bytes) = fs::read(entry.path()) {
                        let suffix = b"_LIMB_is_zero";
                        let mut names = std::collections::BTreeSet::new();
                        for (at, window) in bytes.windows(suffix.len()).enumerate() {
                            if window != suffix {
                                continue;
                            }
                            let start = bytes[..at]
                                .iter()
                                .rposition(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
                                .map_or(0, |index| index + 1);
                            if at - start <= 128 {
                                names.insert(
                                    String::from_utf8_lossy(&bytes[start..at + suffix.len()])
                                        .into_owned(),
                                );
                            }
                        }
                        eprintln!("ring archive {name}: LIMB_is_zero symbol names: {names:?}");
                    }
                }
            }
        }
        // Compare the same project and cache with the system linker. This is
        // diagnostic only: the custom-linker failure still fails the test.
        let reference = Command::new(&mitts)
            .current_dir(source)
            .args([
                "build",
                "--release",
                "--locked",
                "--bin",
                "mitts",
                "--cache-dir",
            ])
            .arg(&cache)
            .arg("--target-dir")
            .arg(&real_target)
            .env("RUSTFLAGS", "-C link-arg=/DEBUG:NONE")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .output()
            .unwrap();
        let tail = String::from_utf8_lossy(&reference.stderr)
            .chars()
            .rev()
            .take(2500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>();
        eprintln!("system-linker comparison: {}\n{tail}", reference.status);
        panic!("Mitts Link failed: {}", output.status);
    }
    success(output);
    let output = success(
        Command::new(real_target.join("release/mitts.exe"))
            .arg("--version")
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("mitts "));
}

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

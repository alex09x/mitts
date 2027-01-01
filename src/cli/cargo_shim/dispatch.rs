/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026–2027 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Shared by Mitts and its standalone Windows launcher. Keep this module std-only.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Environment variable that turns the shim off (`off`, `0`, `false`): all to real Cargo.
pub const SHIM_VAR: &str = "MITTS_CARGO_SHIM";

/// Said by a shim without a Cargo behind it. Every Mitts since 0.5.33 has this text in it, and so
/// has the next one. The Windows installer identifies legacy shims by this text.
pub(super) const NO_OTHER_CARGO: &str =
    "Mitts is running as `cargo` and found no other `cargo` on PATH";

/// Whether `argv0` names `cargo` (`cargo`, `/x/cargo`, `cargo.exe`, `CARGO.EXE`).
pub fn named_cargo(argv0: &OsStr) -> bool {
    let Some(stem) = Path::new(argv0).file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    if cfg!(windows) {
        stem.eq_ignore_ascii_case("cargo")
    } else {
        stem == "cargo"
    }
}

/// Whether the command (`args` after the program name) goes to the real Cargo.
pub fn for_real_cargo(args: &[OsString], shim_setting: Option<&str>) -> bool {
    if matches!(
        shim_setting
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("off" | "0" | "false" | "no")
    ) {
        return true;
    }
    // A `+toolchain` first argument does not change what is asked.
    let mut rest = args.iter().filter_map(|a| a.to_str());
    let mut first = rest.next();
    if first.is_some_and(|a| a.starts_with('+')) {
        first = rest.next();
    }
    matches!(first, Some("--version" | "-V" | "-vV" | "-Vv" | "version"))
}

/// The first `cargo` on `path` (a `PATH` value) that is not the file `own`.
pub fn real_cargo(path: &OsStr, own: &Path) -> Option<PathBuf> {
    let file = format!("cargo{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(&file))
        .filter(|candidate| candidate.is_file())
        .find(|candidate| {
            if is_self(candidate, own) {
                return false;
            }
            // Several launcher directories can be on PATH. Never bounce between them.
            #[cfg(windows)]
            if super::location::is_launcher(candidate) || legacy_shim(candidate) {
                return false;
            }
            true
        })
}

/// An older shim elsewhere on PATH would call back into the launcher. Skip the
/// scan for Rustup's cargo.exe, which is normally a link to rustup.exe.
#[cfg(windows)]
fn legacy_shim(path: &Path) -> bool {
    if is_self(path, &path.with_file_name("rustup.exe")) {
        return false;
    }
    let marker = NO_OTHER_CARGO.as_bytes();
    std::fs::read(path).is_ok_and(|bytes| {
        bytes.starts_with(b"MZ") && bytes.windows(marker.len()).any(|part| part == marker)
    })
}

pub(super) fn is_self(candidate: &Path, own: &Path) -> bool {
    super::file_id::same_file(candidate, own)
        || matches!(
            (candidate.canonicalize(), own.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Started as `cargo` with a command for the real Cargo: runs it and returns its exit
/// code. `None` when Mitts handles the command itself.
pub fn run_if_for_real_cargo(argv: &[OsString]) -> Option<i32> {
    let argv0 = argv.first()?;
    if !named_cargo(argv0) {
        return None;
    }
    let setting = std::env::var(SHIM_VAR).ok();
    if !for_real_cargo(&argv[1..], setting.as_deref()) {
        return None;
    }
    let own = std::env::current_exe().ok()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(cargo) = real_cargo(&path, &own) else {
        eprintln!(
            "error: {NO_OTHER_CARGO} for `{}`",
            argv[1..]
                .iter()
                .map(|a| a.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ")
        );
        return Some(101);
    };
    Some(
        match std::process::Command::new(&cargo).args(&argv[1..]).status() {
            Ok(status) => status.code().unwrap_or(101),
            Err(error) => {
                eprintln!("error: failed to run `{}`: {error}", cargo.display());
                101
            }
        },
    )
}

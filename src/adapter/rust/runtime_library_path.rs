/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dynamic-library search path of a program Mitts starts: a test binary, `mitts run`,
//! and the doctest programs rustdoc builds and runs. As Cargo does for each of them, the
//! profile and deps directories, every build script's `rustc-link-search` directory and
//! the toolchain's `lib` go in front of `LD_LIBRARY_PATH` and `DYLD_FALLBACK_LIBRARY_PATH`
//! (`PATH` on Windows). A library a build script found or built then loads even when the
//! program has no rpath for it.

use crate::core::action::BuildPlan;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

fn rustc_sysroot_lib() -> Option<PathBuf> {
    static SYSROOT_LIB: OnceLock<Option<PathBuf>> = OnceLock::new();
    SYSROOT_LIB
        .get_or_init(|| {
            let rustc = super::compiler::resolve_rustc();
            let out = Command::new(rustc)
                .arg("--print")
                .arg("sysroot")
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if sysroot.is_empty() {
                None
            } else {
                Some(PathBuf::from(sysroot).join("lib"))
            }
        })
        .clone()
}

/// The directories a program built by `plan` loads its dynamic libraries from, in order.
fn library_dirs(plan: &BuildPlan, release: bool) -> Vec<PathBuf> {
    let profile_dir_name = &super::profile::profile_dir(release);
    let profile_dir = plan.target_directory.join(profile_dir_name);
    let mut lib_dirs = vec![profile_dir.join("deps"), profile_dir];

    for art in plan.artifacts.values() {
        if let Some(parent) = art.parent() {
            let p_buf = parent.to_path_buf();
            if !lib_dirs.contains(&p_buf) {
                lib_dirs.push(p_buf);
            }
        }
    }
    for link_args in plan.unit_link_args.values() {
        let mut iter = link_args.iter();
        while let Some(arg) = iter.next() {
            let raw = if arg == "-L" {
                iter.next().map(String::as_str)
            } else {
                arg.strip_prefix("-L")
            };
            if let Some(search) = raw {
                let clean = search
                    .strip_prefix("native=")
                    .or_else(|| search.strip_prefix("dependency="))
                    .or_else(|| search.strip_prefix("all="))
                    .or_else(|| search.strip_prefix("framework="))
                    .unwrap_or(search);
                let p = PathBuf::from(clean);
                if !p.as_os_str().is_empty() && !lib_dirs.contains(&p) {
                    lib_dirs.push(p);
                }
            }
        }
    }
    if let Some(sys_lib) = rustc_sysroot_lib() {
        if !lib_dirs.contains(&sys_lib) {
            lib_dirs.push(sys_lib);
        }
    }
    lib_dirs
}

/// Puts the library directories of `plan` in front of the search path variables of `cmd`.
pub fn apply(cmd: &mut Command, plan: &BuildPlan, release: bool) {
    let lib_dirs = library_dirs(plan, release);

    // Windows finds a program's DLLs through PATH: the library directories go in front of
    // it, as Cargo puts them.
    if cfg!(windows) {
        let current = cmd
            .get_envs()
            .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
            .and_then(|(_, value)| value.map(std::ffi::OsStr::to_os_string))
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let mut paths = lib_dirs;
        paths.extend(std::env::split_paths(&current));
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
        return;
    }
    for var_name in ["LD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"] {
        let mut paths = lib_dirs.clone();
        match std::env::var_os(var_name) {
            Some(ref existing) if !existing.is_empty() => {
                paths.extend(std::env::split_paths(existing));
            }
            _ if var_name == "DYLD_FALLBACK_LIBRARY_PATH" => {
                if let Some(home) = std::env::var_os("HOME") {
                    paths.push(PathBuf::from(home).join("lib"));
                }
                paths.push(PathBuf::from("/usr/local/lib"));
                paths.push(PathBuf::from("/usr/lib"));
            }
            _ => {}
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env(var_name, joined);
        }
    }
}

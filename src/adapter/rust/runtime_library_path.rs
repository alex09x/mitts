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
//! the doctest programs rustdoc builds and runs, and build scripts. As Cargo does for each of them, the
//! profile and deps directories, every build script's `rustc-link-search` directory and
//! the toolchain's `lib` go in front of `LD_LIBRARY_PATH` and `DYLD_FALLBACK_LIBRARY_PATH`
//! (`PATH` on Windows). A library a build script found or built then loads even when the
//! program has no rpath for it.

use crate::core::action::BuildPlan;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// Where the toolchain keeps its own dynamic libraries: the target's libdir (std since about
/// Rust 1.83, and `rustc_driver` from `rustc-dev` on Windows), then `lib`, and before both
/// `bin` on Windows, which holds the compiler's DLLs.
fn toolchain_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let out = Command::new(super::compiler::resolve_rustc())
            .args(["--print", "sysroot", "--print", "target-libdir"])
            .output();
        match out {
            Ok(out) if out.status.success() => {
                dirs_in(&String::from_utf8_lossy(&out.stdout), cfg!(windows))
            }
            _ => Vec::new(),
        }
    })
}

/// The directories for the two lines rustc prints: its sysroot and its target libdir.
fn dirs_in(printed: &str, windows: bool) -> Vec<PathBuf> {
    let mut lines = printed.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(sysroot) = lines.next().map(PathBuf::from) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if windows {
        dirs.push(sysroot.join("bin"));
    }
    dirs.extend(lines.next().map(PathBuf::from));
    dirs.push(sysroot.join("lib"));
    dirs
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
    for dir in toolchain_dirs() {
        if !lib_dirs.contains(dir) {
            lib_dirs.push(dir.clone());
        }
    }
    lib_dirs
}

/// Puts the library directories of `plan` in front of the search path variables of `cmd`.
pub fn apply(cmd: &mut Command, plan: &BuildPlan, release: bool) {
    put_in_front(cmd, library_dirs(plan, release));
}

/// The same for a build script: `-C prefer-dynamic` links it to the toolchain's libstd (#422),
/// and `link_searches` are the directories in which the scripts of its build dependencies have
/// found libraries.
pub(crate) fn apply_to_script(cmd: &mut Command, link_searches: &[String]) {
    let kinds = ["native=", "dependency=", "all=", "framework="];
    let plain = |dir: &String| {
        let kind = kinds.iter().find_map(|kind| dir.strip_prefix(kind));
        PathBuf::from(kind.unwrap_or(dir))
    };
    let mut dirs: Vec<PathBuf> = link_searches.iter().map(plain).collect();
    dirs.extend_from_slice(toolchain_dirs());
    put_in_front(cmd, dirs);
}

fn put_in_front(cmd: &mut Command, lib_dirs: Vec<PathBuf>) {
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

/// What an exit status says when it is not the program's own answer: on Windows an NTSTATUS
/// such as `0xC0000135`, of which a shell shows only the low byte (53).
pub fn abnormal_exit(code: Option<i32>) -> Option<String> {
    let status = code? as u32;
    if !cfg!(windows) || status < 0xC000_0000 {
        return None;
    }
    let name = match status {
        0xC000_0005 => ", STATUS_ACCESS_VIOLATION",
        0xC000_00FD => ", STATUS_STACK_OVERFLOW",
        0xC000_0135 => ", STATUS_DLL_NOT_FOUND: a DLL the program needs is not on PATH",
        0xC000_0139 => ", STATUS_ENTRYPOINT_NOT_FOUND",
        0xC000_0409 => ", STATUS_STACK_BUFFER_OVERRUN",
        _ => "",
    };
    Some(format!("exit code {status:#010X}{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_libdir_is_searched_everywhere_and_bin_on_windows() {
        let printed = "/tc\n/tc/lib/rustlib/t/lib\n";
        let expected = ["/tc/bin", "/tc/lib/rustlib/t/lib", "/tc/lib"].map(PathBuf::from);
        assert_eq!(dirs_in(printed, true), expected);
        assert_eq!(dirs_in(printed, false), expected[1..]);
        assert!(dirs_in("", true).is_empty());
    }

    #[test]
    fn only_a_windows_status_is_abnormal() {
        assert_eq!(abnormal_exit(Some(101)), None);
        assert_eq!(abnormal_exit(None), None);
        let missing_dll = abnormal_exit(Some(0xC000_0135_u32 as i32));
        assert_eq!(missing_dll.is_some(), cfg!(windows));
        if let Some(text) = missing_dll {
            assert!(text.contains("0xC0000135, STATUS_DLL_NOT_FOUND"), "{text}");
        }
    }
}

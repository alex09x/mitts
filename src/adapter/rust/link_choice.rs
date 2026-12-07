/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The linker a C compiler driver runs when its arguments choose one: `-fuse-ld=wild`
//! (gcc and clang) or `--ld-path=/path/to/ld` (clang), either from `-C link-arg` or from
//! rustc itself (`-fuse-ld=lld` with `-B<sysroot>/lib/rustlib/<host>/bin/gcc-ld` for its
//! own rust-lld). The link-timing wrapper sees the driver's arguments, so it records the
//! choice in the unit's report, and the build summary names that linker next to the
//! driver (issue #109: a build linked by wild said only `linker: clang`).
//!
//! The program is found as the drivers find it: `--ld-path` wins over `-fuse-ld`, the
//! last of each counts, a value with a path separator is used as given, and a name is
//! looked up in the `-B` prefixes first and then in `PATH` (as `ld.<name>` for
//! `-fuse-ld`). A choice whose program is not found is still named, without a version.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The prefix of a report line that records a chosen linker.
const REPORT_TAG: &str = "linker\t";

/// A linker chosen in a driver's arguments: the name to show and the program, if found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub name: String,
    pub program: Option<PathBuf>,
}

/// The linker `args` choose for the driver, looked up in the `-B` prefixes and `path`.
/// `None` when they choose none (or `-fuse-ld=ld`, the driver's default).
pub fn chosen(args: &[OsString], path: Option<&OsStr>) -> Option<Chosen> {
    let mut fuse_ld = None;
    let mut ld_path = None;
    let mut prefixes = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].to_string_lossy();
        if let Some(value) = arg.strip_prefix("-fuse-ld=") {
            fuse_ld = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--ld-path=") {
            ld_path = Some(value.to_string());
        } else if arg == "-B" {
            if let Some(next) = args.get(i + 1) {
                prefixes.push(next.to_string_lossy().into_owned());
                i += 1;
            }
        } else if let Some(value) = arg.strip_prefix("-B") {
            prefixes.push(value.to_string());
        }
        i += 1;
    }
    if let Some(value) = ld_path.filter(|v| !v.is_empty()) {
        if has_separator(&value) {
            return Some(as_given(&value));
        }
        return Some(Chosen {
            program: find(&value, &[], path),
            name: value,
        });
    }
    let value = fuse_ld.filter(|v| !v.is_empty() && v != "ld")?;
    if has_separator(&value) {
        return Some(as_given(&value));
    }
    Some(Chosen {
        program: find(&format!("ld.{value}"), &prefixes, path),
        name: value,
    })
}

/// [`chosen`] for the arguments rustc gave the driver, reading an `@file` among them as
/// rustc writes one when the command line is too long: an argument per line, with `\`
/// before a backslash or a space.
pub fn chosen_in_invocation(args: &[OsString], path: Option<&OsStr>) -> Option<Chosen> {
    let mut expanded = Vec::with_capacity(args.len());
    for arg in args {
        let text = arg.to_string_lossy();
        match text
            .strip_prefix('@')
            .and_then(|file| std::fs::read_to_string(file).ok())
        {
            Some(contents) => {
                expanded.extend(contents.lines().map(|l| OsString::from(unescape(l))))
            }
            None => expanded.push(arg.clone()),
        }
    }
    chosen(&expanded, path)
}

fn unescape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

/// The report line for a link by `driver` with `chosen`.
pub fn report_line(driver: &str, chosen: &Chosen) -> String {
    let program = chosen
        .program
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{REPORT_TAG}{driver}\t{}\t{program}", chosen.name)
}

/// The driver and chosen linker of a report line written by [`report_line`].
pub fn parse_report_line(line: &str) -> Option<(String, Chosen)> {
    let mut parts = line.strip_prefix(REPORT_TAG)?.splitn(3, '\t');
    let driver = parts.next()?.to_string();
    let name = parts.next()?.to_string();
    let program = parts.next()?.trim_end();
    Some((
        driver,
        Chosen {
            name,
            program: (!program.is_empty()).then(|| PathBuf::from(program)),
        },
    ))
}

fn has_separator(value: &str) -> bool {
    value.contains('/') || (cfg!(windows) && value.contains('\\'))
}

fn as_given(value: &str) -> Chosen {
    let path = PathBuf::from(value);
    Chosen {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| value.to_string()),
        program: Some(path),
    }
}

/// `name` in each `-B` prefix (a directory, or a prefix the name is appended to, as gcc
/// reads it), then in each `PATH` directory.
fn find(name: &str, prefixes: &[String], path: Option<&OsStr>) -> Option<PathBuf> {
    let from_prefixes = prefixes.iter().map(|prefix| {
        let dir = Path::new(prefix);
        if dir.is_dir() {
            dir.join(name)
        } else {
            PathBuf::from(format!("{prefix}{name}"))
        }
    });
    let from_path: Vec<PathBuf> = path
        .map(|p| std::env::split_paths(p).map(|dir| dir.join(name)).collect())
        .unwrap_or_default();
    from_prefixes
        .chain(from_path)
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[cfg(test)]
#[path = "link_choice_tests.rs"]
mod tests;

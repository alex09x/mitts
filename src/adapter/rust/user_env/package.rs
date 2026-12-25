/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the text of a package shows about the variables that it reads.

use super::super::env_macro::scan_env_macros;
use super::super::types::EnvMacroDiscovery;
use super::is_set;
use memchr::memmem;
use std::fs;
use std::path::Path;

/// Larger files are no part of a program.
const MAX_LEN: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Found {
    /// A source file reads a variable of the user.
    pub(super) reads: bool,
    /// Something looks like it: a macro with another name, a file that is included, a string of
    /// which a script makes a source file, or a comment.
    pub(super) may_read: bool,
    /// So may the crates that use its macros.
    pub(super) in_macros: bool,
}

impl Found {
    pub(super) fn number(self) -> u8 {
        u8::from(self.reads) | u8::from(self.may_read) << 1 | u8::from(self.in_macros) << 2
    }

    pub(super) fn from_number(number: &str) -> Option<Self> {
        let number: u8 = number.parse().ok().filter(|number| *number < 8)?;
        Some(Self {
            reads: number & 1 != 0,
            may_read: number & 2 != 0,
            in_macros: number & 4 != 0,
        })
    }

    fn add(&mut self, other: Self) {
        self.reads |= other.reads;
        self.may_read |= other.may_read;
        self.in_macros |= other.in_macros;
    }
}

struct Package {
    has_script: bool,
    is_proc_macro: bool,
}

/// Looks through the package in `dir`.
pub(super) fn look(dir: &Path, has_script: bool) -> Found {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let is_proc_macro = ["proc-macro", "proc_macro"].iter().any(|key| {
        let mut lines = manifest.lines().filter_map(|line| line.split_once('='));
        lines.any(|(name, value)| name.trim() == *key && value.trim().starts_with("true"))
    });
    let package = Package {
        has_script,
        is_proc_macro,
    };
    let mut has_parts = false;
    let mut found = Found::default();
    package.sources(dir, true, &mut found, &mut has_parts);
    if has_parts {
        package.others(dir, true, &mut found);
    }
    found
}

impl Package {
    /// The source files, but for tests and such, which are not compiled in a dependency.
    /// `has_parts` when they include others.
    fn sources(&self, dir: &Path, is_root: bool, found: &mut Found, has_parts: &mut bool) {
        for (path, name) in entries(dir) {
            if path.is_dir() {
                let is_own = ["tests", "benches", "examples", "target"].contains(&&*name);
                if !(is_root && is_own) {
                    self.sources(&path, false, found, has_parts);
                }
            } else if name.ends_with(".rs") {
                let bytes = fs::read(&path).unwrap_or_default();
                *has_parts |= includes_others(&bytes);
                if memmem::find(&bytes, b"env").is_some() {
                    let is_script = is_root && name == "build.rs";
                    found.add(self.source(&bytes, is_script));
                }
            }
        }
    }

    fn source(&self, bytes: &[u8], is_script: bool) -> Found {
        let text = String::from_utf8_lossy(bytes);
        let reads = match std::panic::catch_unwind(|| scan_env_macros(&text)) {
            Ok(EnvMacroDiscovery::Tracked(names)) => {
                names.iter().any(|name| !is_set(name, self.has_script))
            }
            Ok(EnvMacroDiscovery::UntrackedDynamic) | Err(_) => true,
        };
        let seen = self.words(bytes);
        Found {
            reads,
            may_read: seen.may_read,
            // The build script gives no macros to other crates.
            in_macros: !is_script
                && (seen.in_macros || reads && (self.is_proc_macro || has_macros(bytes))),
        }
    }

    /// Every file that is no source by its name or place.
    fn others(&self, dir: &Path, is_root: bool, found: &mut Found) {
        for (path, name) in entries(dir) {
            if path.is_dir() {
                if !is_root || name != "target" {
                    self.others(&path, false, found);
                }
            } else if path.metadata().is_ok_and(|file| file.len() <= MAX_LEN) {
                found.add(self.words(&fs::read(&path).unwrap_or_default()));
            }
        }
    }

    /// The words of such a macro, wherever they are.
    fn words(&self, bytes: &[u8]) -> Found {
        // `option_env` without `!` gives the macro another name, or makes one.
        let mut names = memmem::find_iter(bytes, b"option_env");
        let is_renamed = names.any(|at| !bytes[at + 10..].trim_ascii_start().starts_with(b"!"))
            || renames_env(bytes)
            || self.is_proc_macro && memmem::find(bytes, b"\"env\"").is_some();
        let may_read = is_renamed || {
            let mut words = memmem::find_iter(bytes, b"env").filter(|at| is_word(&bytes[..*at]));
            words.any(|at| {
                let after = bytes[at + 3..].trim_ascii_start().strip_prefix(b"!");
                after.is_some_and(|after| !self.is_harmless(after))
            })
        };
        Found {
            reads: false,
            may_read,
            in_macros: is_renamed || may_read && (self.is_proc_macro || has_macros(bytes)),
        }
    }

    /// Whether what follows `env!` names a variable that Mitts sets, also in a string.
    fn is_harmless(&self, after: &[u8]) -> bool {
        let after = after.trim_ascii_start();
        let Some(after) = after.strip_prefix(b"(").or(after.strip_prefix(b"[")) else {
            return false;
        };
        let after = after.trim_ascii_start();
        let after = after.strip_prefix(b"\\").unwrap_or(after);
        let Some(after) = after.strip_prefix(b"\"") else {
            return false;
        };
        let end = after.iter().position(|byte| matches!(byte, b'"' | b'\\'));
        let name = end.and_then(|end| std::str::from_utf8(&after[..end]).ok());
        name.is_some_and(|name| is_set(name, self.has_script))
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = (std::path::PathBuf, String)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| (entry.path(), entry.file_name().to_string_lossy().into()))
}

fn has_macros(bytes: &[u8]) -> bool {
    memmem::find(bytes, b"macro_rules").is_some()
}

fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `env` begins a word after `before`, or ends `option_env`: `dotenv!` is another macro.
fn is_word(before: &[u8]) -> bool {
    let before = before.strip_suffix(b"option_").unwrap_or(before);
    !before.last().is_some_and(|byte| is_letter(*byte))
}

/// `use std::env as e;` with a use of `e!`, or for others to use. Mostly the module is meant.
fn renames_env(bytes: &[u8]) -> bool {
    memmem::find_iter(bytes, b"env as ").any(|at| {
        let name = bytes[at + 7..].trim_ascii_start();
        let end = name.iter().position(|byte| !is_letter(*byte));
        let call = [&name[..end.unwrap_or(name.len())], b"!"].concat();
        let line = memmem::rfind(&bytes[..at], b";").map_or(0, |end| end + 1);
        let is_public = memmem::find(&bytes[line..at], b"pub").is_some();
        is_word(&bytes[..at]) && (is_public || memmem::find(bytes, &call).is_some())
    })
}

/// Whether a source file includes one that is not looked at with the sources. Those in `OUT_DIR`
/// are written by the script.
fn includes_others(bytes: &[u8]) -> bool {
    let has = |text: &[u8], word: &str| memmem::find(text, word.as_bytes()).is_some();
    let is_other = |at: usize, end: u8| {
        let text = bytes[at..].split(|byte| *byte == end).next().unwrap_or(b"");
        let mut dirs = ["tests/", "benches/", "examples/", "target/"].iter();
        !has(text, "OUT_DIR") && (!has(text, ".rs\"") || dirs.any(|dir| has(text, dir)))
    };
    memmem::find_iter(bytes, b"include!").any(|at| is_other(at, b';'))
        || memmem::find_iter(bytes, b"#[path").any(|at| is_other(at, b']'))
}

#[cfg(test)]
#[path = "package_tests.rs"]
mod tests;

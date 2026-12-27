/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which files in the store are its own. Whatever is removed there goes through here: only files
//! with a name that Mitts gives, and none that a link leads to.

use crate::core::cache_layout;
use crate::core::cache_retire::digest_file;
use crate::core::gc::sweep::named_artifact;
use crate::core::owned_dir::is_directory;
use std::ffi::OsStr;
use std::fs::{self, DirEntry};
use std::path::{Path, PathBuf};

/// Whether `dir`, the directory of a kind of files, and the one it is in are no links.
fn is_own(dir: &Path) -> bool {
    is_directory(dir) && dir.parent().is_some_and(is_directory)
}

/// The files in `dir`, and in the directories there by the first letters of a name, that are
/// called like a key with one of `ends` after it.
pub(super) fn named_by_key(dir: &Path, ends: &[&str]) -> Vec<PathBuf> {
    let entries = is_own(dir).then(|| cache_layout::entries(dir));
    let entries = entries.into_iter().flatten().flatten().flatten();
    let is_ours = |name: &str| ends.iter().any(|end| digest_file(name, end));
    entries
        .filter(|entry| entry.file_name().to_str().is_some_and(is_ours))
        .map(|entry| entry.path())
        .collect()
}

/// The libraries in `dir` under the names for rustc.
pub(super) fn libraries(dir: &Path) -> Vec<PathBuf> {
    let is_library = |entry: &DirEntry| {
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && entry.file_name().to_str().is_some_and(named_artifact)
    };
    entries(dir, is_library)
}

/// The directories in `dir` with the runs of a build script each.
pub(super) fn scripts(dir: &Path) -> Vec<PathBuf> {
    // Where paths have to be short, a name has the first letters of a key.
    let is_key = |name: &str| {
        matches!(name.len(), 24 | 64) && name.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let is_script = |entry: &DirEntry| {
        entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry.file_name().to_str().is_some_and(is_key)
    };
    entries(dir, is_script)
}

fn entries(dir: &Path, is_ours: impl Fn(&DirEntry) -> bool) -> Vec<PathBuf> {
    let entries = is_own(dir).then(|| fs::read_dir(dir));
    let entries = entries.into_iter().flatten().flatten().flatten();
    entries.filter(is_ours).map(|entry| entry.path()).collect()
}

/// Removes `file`, which is in `dir` or in the directories there by the first letters of its
/// name.
pub(super) fn remove(dir: &Path, file: &Path) -> bool {
    let mut between = file.ancestors().skip(1).take_while(|above| *above != dir);
    let is_removed = is_own(dir) && between.all(is_directory) && crate::core::unlink::removed(file);
    if is_removed {
        cache_layout::trim(dir, file);
    }
    is_removed
}

/// Puts a new file with `text` in the place of `file`, also when that is a link.
pub(super) fn write(file: &Path, text: &str) {
    let name = file.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let new = file.with_file_name(format!(".new-{name}"));
    let _ = fs::remove_file(&new);
    if fs::write(&new, text).is_ok() {
        let _ = fs::rename(&new, file);
    }
}

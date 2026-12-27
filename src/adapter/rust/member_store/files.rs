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

use crate::adapter::rust::artifact_kind::kind_of_extension;
use crate::core::cache_layout;
use crate::core::cache_retire::digest_file;
use crate::core::owned_dir::{is_directory, is_file};
use std::ffi::OsStr;
use std::fs::{self, DirEntry};
use std::path::{Component, Path, PathBuf};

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
            && entry.file_name().to_str().is_some_and(is_library_name)
    };
    entries(dir, is_library)
}

/// `lib<crate>-<16 digits>.<extension>`, see [`crate::core::cas::ContentAddressedStore`].
fn is_library_name(name: &str) -> bool {
    let parts = name
        .strip_prefix("lib")
        .and_then(|name| name.rsplit_once('.'))
        .and_then(|(name, end)| Some((name.rsplit_once('-')?, end)));
    parts.is_some_and(|((krate, version), end)| {
        !krate.is_empty()
            && krate.chars().all(|c| c.is_alphanumeric() || c == '_')
            && version.len() == 16
            && version.bytes().all(|byte| byte.is_ascii_hexdigit())
            && kind_of_extension(end).is_some()
    })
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

/// Whether `dir` is `root` or in it, and no link leads there from `root`.
pub(super) fn is_within(root: &Path, dir: &Path) -> bool {
    let mut parts = dir
        .strip_prefix(root)
        .into_iter()
        .flat_map(Path::components);
    let mut between = dir.ancestors().take_while(|above| *above != root);
    dir.starts_with(root)
        && parts.all(|part| matches!(part, Component::Normal(_)))
        && between.all(is_directory)
}

/// Removes `file` if it is in `dir` or in the directories there by the first letters of its name.
pub(super) fn remove(dir: &Path, file: &Path) -> bool {
    let is_removed = is_in_place(dir, file)
        && is_own(dir)
        && file.parent().is_some_and(|above| is_within(dir, above))
        && is_file(file)
        && crate::core::unlink::removed(file);
    if is_removed {
        cache_layout::trim(dir, file);
    }
    is_removed
}

fn is_in_place(dir: &Path, file: &Path) -> bool {
    let Ok(below) = file.strip_prefix(dir) else {
        return false;
    };
    let name = |part| match part {
        Component::Normal(name) => name.to_str(),
        _ => None,
    };
    let names: Option<Vec<&str>> = below.components().map(name).collect();
    match names.as_deref() {
        Some([_]) => true,
        Some([a, b, c, name]) => {
            cache_layout::levels(name.split('.').next().unwrap_or("")) == Some([a, b, c])
        }
        _ => false,
    }
}

/// Puts a new file with `text` in the place of `file`, also when that is a link.
pub(super) fn write(file: &Path, text: &str) {
    let name = file.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let new = file.with_file_name(format!(".new-{name}"));
    let _ = fs::remove_file(&new);
    let is_written = fs::write(&new, text).and_then(|()| fs::rename(&new, file));
    if is_written.is_err() {
        let _ = fs::remove_file(&new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_in_another_place_is_not_removed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("cas/objects");
        let (key, other) = ("ab".repeat(32), "cd".repeat(32));
        let theirs = [
            temp.path().join("other/keep"),
            temp.path().join("cas/keep"),
            dir.join("below/keep"),
            dir.join("ab/ab/ab").join(&other),
            dir.join("ab/ab").join(&key),
        ];
        let ours = [dir.join(&other), dir.join("ab/ab/ab").join(&key)];
        for file in theirs.iter().chain(&ours) {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        let above = dir.join("../keep");
        for file in theirs.iter().chain([&above, &dir, &dir.join("ab")]) {
            assert!(!remove(&dir, file), "{file:?}");
            assert!(file.exists(), "{file:?}");
        }
        assert!(ours.iter().all(|file| remove(&dir, file)));
    }

    #[test]
    fn the_names_of_libraries() {
        let version = "0123456789abcdef";
        for end in ["rlib", "rmeta", "so", "dylib", "dll", "a", "lib"] {
            assert!(is_library_name(&format!("libmy_crate-{version}.{end}")));
        }
        for name in [
            "libnotes-deadbeef.rlib".to_string(),
            format!("libnotes-{version}.txt"),
            format!("libnotes-{version}"),
            format!("lib-{version}.rlib"),
            format!("libmy.notes-{version}.rlib"),
            format!("notes-{version}.rlib"),
        ] {
            assert!(!is_library_name(&name), "{name}");
        }
    }
}

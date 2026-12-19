/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where unpacked DWARF objects say their `.dwo` files are (issue #321).
//!
//! An object built with `-C split-debuginfo=unpacked` records the absolute path of its
//! `.dwo` file. Pointing that at the worktree's `deps` tied the unit to one worktree: its key
//! had to name the directory, and a second worktree of the same commit compiled everything
//! again. The path now names `<cache>/split-dwarf/<unit>/`, a directory of the shared cache
//! that only this unit's key selects: the key names the `split-dwarf` root, the unit's own
//! subdirectory comes from the key and so does not feed back into it. The `.dwo` files are
//! placed there (store links) on compile and on every hit, and in `deps` as before.
//!
//! Each directory lists the store objects it holds in [`HASHES`]; a GC that no longer has
//! one of them removes the directory (a binary built from it loses debug info only), and a
//! directory without the list, left by a build that stopped, goes after an hour.

use crate::core::action_cache::CachedOutput;
use crate::core::cas::ContentAddressedStore;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Directory of the cache root holding one subdirectory per unit with unpacked DWARF.
pub const ROOT: &str = "split-dwarf";
/// The store objects a unit's directory holds, one hash per line.
const HASHES: &str = ".mitts-hashes";
/// A directory without its list after this long belongs to a build that stopped.
const UNFINISHED: Duration = Duration::from_secs(3600);

/// `<cache>/split-dwarf`, absolute: the objects record it and rustc runs elsewhere.
pub fn root(cache_root: &Path) -> PathBuf {
    let root = cache_root.join(ROOT);
    std::path::absolute(&root).unwrap_or(root)
}

/// The directory of the unit compiled under `key` (the key before rustc runs).
pub fn unit_dir(cache_root: &Path, key: &str) -> PathBuf {
    root(cache_root).join(crate::core::action_cache::safe_key_file_name(key))
}

/// Places the unit's `.dwo` files (`files`, as an entry names them) in `dir` and records
/// their store objects. Files already there with the right size are kept.
pub fn place(cas: &ContentAddressedStore, files: &[(PathBuf, CachedOutput)], dir: &Path) -> bool {
    let dwo: Vec<&(PathBuf, CachedOutput)> = files
        .iter()
        .filter(|(rel, _)| rel.extension().is_some_and(|e| e == "dwo"))
        .collect();
    if dwo.is_empty() {
        return true;
    }
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    for (rel, out) in &dwo {
        let dest = dir.join(rel);
        if fs::metadata(&dest).is_ok_and(|m| m.len() == out.file_size) {
            continue;
        }
        if cas.restore_object(&out.cas_hash, &dest, false).is_err() {
            return false;
        }
    }
    let list: String = dwo
        .iter()
        .map(|(_, o)| format!("{}\n", o.cas_hash))
        .collect();
    write_list(dir, &list)
}

fn write_list(dir: &Path, list: &str) -> bool {
    let path = dir.join(HASHES);
    if fs::read_to_string(&path).is_ok_and(|old| old == list) {
        return true;
    }
    let tmp = dir.join(format!("{HASHES}.{}", std::process::id()));
    fs::write(&tmp, list).is_ok() && fs::rename(&tmp, &path).is_ok()
}

/// Removes the unit directories that name a store object outside `remaining`, and those a
/// build left unfinished; returns how many it removed.
pub fn prune(cache_root: &Path, remaining: &HashSet<&str>, now: SystemTime) -> usize {
    let Ok(entries) = fs::read_dir(cache_root.join(ROOT)) else {
        return 0;
    };
    let mut removed = 0;
    for dir in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let stale = match fs::read_to_string(dir.join(HASHES)) {
            Ok(list) => list
                .lines()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .any(|h| !remaining.contains(h)),
            Err(_) => fs::metadata(&dir)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > UNFINISHED),
        };
        if stale && super::build_script_cas::remove_dir_all_readonly_safe(&dir).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_goes_when_one_of_its_objects_is_gone_or_it_was_never_finished() {
        let cache = tempfile::tempdir().unwrap();
        let root = cache.path().join(ROOT);
        for (name, list) in [("kept", "aa\nbb\n"), ("dropped", "aa\ncc\n")] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join(HASHES), list).unwrap();
            fs::write(root.join(name).join("x.dwo"), b"d").unwrap();
        }
        fs::create_dir_all(root.join("unfinished")).unwrap();
        let remaining: HashSet<&str> = ["aa", "bb"].into_iter().collect();

        assert_eq!(prune(cache.path(), &remaining, SystemTime::now()), 1);
        assert!(root.join("kept/x.dwo").is_file());
        assert!(!root.join("dropped").exists());
        assert!(
            root.join("unfinished").is_dir(),
            "a build may still be filling it"
        );

        let later = SystemTime::now() + UNFINISHED + Duration::from_secs(1);
        assert_eq!(prune(cache.path(), &remaining, later), 1);
        assert!(!root.join("unfinished").exists());
    }

    #[test]
    fn the_unit_directory_is_under_the_root_and_named_by_the_key() {
        let a = unit_dir(Path::new("/c"), "k1");
        assert!(a.starts_with(root(Path::new("/c"))));
        assert_ne!(a, unit_dir(Path::new("/c"), "k2"));
    }
}

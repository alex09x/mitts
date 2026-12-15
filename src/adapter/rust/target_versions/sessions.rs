/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One rustc incremental session per target in `mitts-incremental`.
//!
//! rustc keeps a directory per crate identity (`<crate>-<id>`); a crate gets another one
//! whenever its features, flags, profile or toolchain change, and the old one was removed
//! only after a week untouched. A busy checkout kept a week of them (11 GB in one target).
//! Compare sessions only inside the same unit directory. Legacy flat sessions
//! have no known owner and remain subject to the age-based sweep.

use super::super::compiler_args::incremental::is_session_unit;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

/// The session directories under a root and their modification times, before a build.
type Sessions = BTreeMap<String, Option<SystemTime>>;
// The root may be canonicalized between snapshot and cleanup.
pub(super) type Snapshot = BTreeMap<std::ffi::OsString, Sessions>;

/// The crate a session directory belongs to: `vb` for `vb-0jp4m9j6la1j3`.
fn crate_of(dir_name: &str) -> Option<&str> {
    dir_name
        .rsplit_once('-')
        .map(|(krate, _)| krate)
        .filter(|k| !k.is_empty() && !dir_name.starts_with('.'))
}

fn modified(entry: &fs::DirEntry) -> Option<Option<SystemTime>> {
    let meta = entry.metadata().ok().filter(|m| m.is_dir())?;
    Some(meta.modified().ok())
}

/// The session directories under `root` as they are now.
pub(super) fn snapshot(root: &Path) -> Snapshot {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(is_session_unit)
        .map(|unit| (unit.file_name(), unit_sessions(&unit.path())))
        .collect()
}

fn unit_sessions(root: &Path) -> Sessions {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            crate_of(&name)?;
            Some((name, modified(&e)?))
        })
        .collect()
}

/// Removes the session directories of every crate a build wrote into (compared with
/// `before`) other than the ones it wrote. The bytes freed.
pub(super) fn prune(root: &Path, before: &Snapshot) -> u64 {
    snapshot(root)
        .into_iter()
        .filter_map(|(unit, now)| {
            let old = before.get(&unit)?;
            Some(prune_unit(&root.join(unit), old, &now))
        })
        .sum()
}

fn prune_unit(root: &Path, before: &Sessions, now: &Sessions) -> u64 {
    let written: HashSet<&str> = now
        .iter()
        .filter(|(name, time)| before.get(name.as_str()) != Some(time))
        .map(|(name, _)| name.as_str())
        .collect();
    let crates: HashSet<&str> = written.iter().filter_map(|n| crate_of(n)).collect();
    let mut freed = 0;
    for name in now.keys() {
        let replaced = crate_of(name).is_some_and(|k| crates.contains(k));
        if replaced && !written.contains(name.as_str()) {
            freed += super::remove(&root.join(name));
        }
    }
    freed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(root: &Path, name: &str) {
        fs::create_dir_all(root.join(name).join("s-1")).unwrap();
        fs::write(root.join(name).join("s-1/data"), "12345").unwrap();
    }

    #[test]
    fn a_compile_replaces_the_crates_other_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let unit = dir.path().join("u0123456789abcdef");
        let root = unit.as_path();
        session(root, "app-0old");
        session(root, "app-0older");
        let other = dir.path().join("ufedcba9876543210");
        session(&other, "app-0x");
        // The target lock resolves the root before cleanup, after the snapshot.
        fs::create_dir(dir.path().join("alias")).unwrap();
        let before = snapshot(&dir.path().join("alias/.."));
        session(root, "app-0new");
        let freed = prune(dir.path(), &before);

        assert!(root.join("app-0new").is_dir(), "this build's session");
        assert!(!root.join("app-0old").exists(), "replaced");
        assert!(!root.join("app-0older").exists(), "replaced");
        assert!(other.join("app-0x").is_dir(), "same name, different target");
        assert_eq!(freed, 10);
    }

    #[test]
    fn a_build_that_compiles_nothing_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let unit = dir.path().join("u0123456789abcdef");
        let root = unit.as_path();
        session(root, "app-0a");
        session(root, "app-0b");
        let before = snapshot(dir.path());
        assert_eq!(prune(dir.path(), &before), 0);
        assert!(root.join("app-0a").is_dir() && root.join("app-0b").is_dir());
    }

    #[test]
    fn crate_names_come_from_session_directories() {
        assert_eq!(crate_of("vb-0jp4m9j6la1j3"), Some("vb"));
        assert_eq!(crate_of("my_crate-1gbwb81loyic9"), Some("my_crate"));
        assert_eq!(crate_of(".commands"), None);
        assert_eq!(crate_of("nodash"), None);
    }
}

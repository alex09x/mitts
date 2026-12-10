/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One rustc incremental session per crate in `mitts-incremental`: the last one written.
//!
//! rustc keeps a directory per crate identity (`<crate>-<id>`); a crate gets another one
//! whenever its features, flags, profile or toolchain change, and the old one was removed
//! only after a week untouched. A busy checkout kept a week of them (11 GB in one target).
//! Now, when a build compiles a crate into a session directory (a new one, or one that
//! changed since the build began), the crate's other session directories are removed.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

/// The session directories under a root and their modification times, before a build.
pub(super) type Snapshot = BTreeMap<String, Option<SystemTime>>;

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
    let now = snapshot(root);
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
        let root = dir.path();
        session(root, "app-0old");
        session(root, "app-0older");
        session(root, "other-0x");
        let before = snapshot(root);
        // The build compiles `app` into a new session and leaves `other` alone.
        session(root, "app-0new");
        let freed = prune(root, &before);

        assert!(root.join("app-0new").is_dir(), "this build's session");
        assert!(!root.join("app-0old").exists(), "replaced");
        assert!(!root.join("app-0older").exists(), "replaced");
        assert!(
            root.join("other-0x").is_dir(),
            "a crate this build did not compile"
        );
        assert_eq!(freed, 10);
    }

    #[test]
    fn a_build_that_compiles_nothing_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        session(root, "app-0a");
        session(root, "app-0b");
        let before = snapshot(root);
        assert_eq!(prune(root, &before), 0);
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

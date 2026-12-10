/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One rustc incremental session per crate and command in `mitts-incremental`.
//!
//! rustc keeps a directory per crate identity (`<crate>-<id>`); a crate gets another one
//! whenever its features, flags, profile or toolchain change, and the old one was removed
//! only after a week untouched. A busy checkout kept a week of them (11 GB in one target).
//! A build records the directories its compiles wrote (new, or changed since the build
//! began), per command; when it may remove files, the other directories of those crates go
//! unless another command's last build wrote them (`mitts build` and `mitts test` of one
//! crate keep a session each, so switching between them still compiles incrementally).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

/// Per command, the session directories of each crate its last build wrote.
const STATE_DIR: &str = ".commands";

/// The session directories under `root` and their modification times, before a build.
pub(super) type Snapshot = BTreeMap<String, Option<SystemTime>>;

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

/// The crate a session directory belongs to: `vb` for `vb-0jp4m9j6la1j3`.
fn crate_of(dir_name: &str) -> Option<&str> {
    dir_name
        .rsplit_once('-')
        .map(|(krate, _)| krate)
        .filter(|k| !k.is_empty() && !dir_name.starts_with('.'))
}

/// Records, for `mode`, the session directories under `root` that are new or changed since
/// `before` was taken.
pub(super) fn record(root: &Path, mode: &str, before: &Snapshot) {
    let mut written: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(krate) = crate_of(&name) else {
            continue;
        };
        let Some(now) = modified(&entry) else {
            continue;
        };
        if before.get(&name) != Some(&now) {
            written
                .entry(krate.to_string())
                .or_default()
                .insert(name.clone());
        }
    }
    if written.is_empty() {
        return;
    }
    let file = root.join(STATE_DIR).join(mode);
    let mut sessions = read_state(&file);
    sessions.extend(written);
    let text: String = sessions
        .iter()
        .flat_map(|(krate, dirs)| dirs.iter().map(move |d| format!("{krate}\t{d}\n")))
        .collect();
    let _ = fs::create_dir_all(root.join(STATE_DIR));
    let _ = fs::write(file, text);
}

fn read_state(file: &Path) -> BTreeMap<String, BTreeSet<String>> {
    let mut sessions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in fs::read_to_string(file).unwrap_or_default().lines() {
        if let Some((krate, dir)) = line.split_once('\t') {
            sessions
                .entry(krate.to_string())
                .or_default()
                .insert(dir.to_string());
        }
    }
    sessions
}

/// Removes the session directories of every recorded crate that no command's last build
/// wrote. The bytes freed.
pub(super) fn prune(root: &Path) -> u64 {
    let mut keep: HashSet<String> = HashSet::new();
    let mut crates: HashSet<String> = HashSet::new();
    for entry in fs::read_dir(root.join(STATE_DIR))
        .into_iter()
        .flatten()
        .flatten()
    {
        for (krate, dirs) in read_state(&entry.path()) {
            crates.insert(krate);
            keep.extend(dirs);
        }
    }
    let mut freed = 0;
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(krate) = crate_of(&name) else {
            continue;
        };
        if keep.contains(&name) || !crates.contains(krate) || !entry.path().is_dir() {
            continue;
        }
        freed += super::remove(&entry.path());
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
    fn a_compile_replaces_the_crates_other_sessions_but_not_another_commands() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Sessions from before: one of `app` nobody uses now, one of a crate not compiled below.
        session(root, "app-0old");
        session(root, "other-0x");
        // `mitts test` compiles `app`.
        let before_test = snapshot(root);
        session(root, "app-0test");
        record(root, "Test", &before_test);
        // `mitts build` compiles `app`.
        let before_build = snapshot(root);
        session(root, "app-0new");
        record(root, "Build", &before_build);
        let freed = prune(root);

        assert!(root.join("app-0new").is_dir(), "this build's session");
        assert!(
            root.join("app-0test").is_dir(),
            "the test command's session"
        );
        assert!(!root.join("app-0old").exists(), "replaced");
        assert!(
            root.join("other-0x").is_dir(),
            "a crate no command compiled since"
        );
        assert_eq!(freed, 5);
    }

    #[test]
    fn crate_names_come_from_session_directories() {
        assert_eq!(crate_of("vb-0jp4m9j6la1j3"), Some("vb"));
        assert_eq!(crate_of("my_crate-1gbwb81loyic9"), Some("my_crate"));
        assert_eq!(crate_of(".commands"), None);
        assert_eq!(crate_of("nodash"), None);
    }
}

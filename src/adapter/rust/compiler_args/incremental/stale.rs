/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Removal of the sessions nobody has compiled into for a week.

use super::is_session_unit;
use crate::core::lock::FileLock;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// How long a session directory may stay untouched before a build removes it.
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

static PRUNED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Removes, once per process and directory, the crate session directories nobody compiled
/// into for [`STALE_AFTER`]: a feature set, a target or a crate identity no longer built
/// (sessions of earlier Mitts versions included). rustc rewrites a directory on every
/// compile into it; one only restored from the cache for a week loses its session and
/// compiles in full once on its next edit.
pub(super) fn prune_once(root: &Path) {
    if PRUNED.lock().unwrap().insert(root.to_path_buf()) {
        prune_stale(root, SystemTime::now());
    }
}

fn prune_stale(root: &Path, now: SystemTime) {
    for entry in entries(root) {
        if is_session_unit(&entry) {
            prune_unit(&entry.path(), now);
        } else if is_stale(&entry.path(), now) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// rustc updates the crate's directory below the unit's, not the unit's own.
fn prune_unit(unit: &Path, now: SystemTime) {
    let crates: Vec<PathBuf> = entries(unit).map(|entry| entry.path()).collect();
    let empty = crates.is_empty() && is_stale(unit, now);
    if !empty && !crates.iter().any(|path| is_stale(path, now)) {
        return;
    }
    // Another process may be starting a compile into a session nobody used for a week.
    let Ok(Some(_lock)) = FileLock::try_acquire_exclusive(&unit.with_extension("lock")) else {
        return;
    };
    let unit_is_stale = is_stale(unit, now);
    for path in crates.iter().filter(|path| is_stale(path, now)) {
        let _ = fs::remove_dir_all(path);
    }
    if unit_is_stale {
        let _ = fs::remove_dir(unit);
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir).into_iter().flatten().flatten()
}

fn is_stale(dir: &Path, now: SystemTime) -> bool {
    fs::symlink_metadata(dir)
        .ok()
        .filter(|meta| meta.is_dir())
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| now.duration_since(time).ok())
        .is_some_and(|age| age > STALE_AFTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_session_directories_untouched_for_a_week_are_pruned() {
        let temp = tempfile::tempdir().unwrap();
        let session = temp.path().join("vb-0jp4m9j6la1j3");
        let unit = temp.path().join("u0123456789abcdef");
        let nested = unit.join("vb-0jp4m9j6la1j3");
        fs::create_dir_all(nested.join("s-1-working")).unwrap();
        fs::create_dir_all(session.join("s-1-working")).unwrap();
        fs::write(temp.path().join("not-a-session"), "").unwrap();
        let day = Duration::from_secs(24 * 60 * 60);

        prune_stale(temp.path(), SystemTime::now() + 6 * day);
        assert!(session.exists(), "six days old: kept");
        assert!(nested.exists());

        prune_stale(temp.path(), SystemTime::now() + 8 * day);
        assert!(!session.exists(), "eight days old: removed");
        assert!(!unit.exists());
        assert!(
            temp.path().join("not-a-session").exists(),
            "files are left alone"
        );
    }
}

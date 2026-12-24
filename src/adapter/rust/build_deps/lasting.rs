/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A dependency directory that stays from one build to the next (macOS).
//!
//! A store object reaches a directory as a clone there, and a clone is a new file to the
//! system. With a new directory for each build an edit of one crate in a workspace of 100
//! targets began with 460 clones, and the compilers read what is in them from the disk once
//! more. So the directory stays, `<target>/<profile>/.mitts-deps`, and a build replaces only
//! the files that differ. The linker records where it found each library, too, and a debugger
//! looks for it there.
//!
//! One build at a time has the directory: two builds of different sources use the same names.
//! The next one takes `.mitts-deps-1` and so on; the path is as short as Cargo's
//! `<target>/<profile>/deps`, because rustc resolves each part of it for every library.
//! A file that no build has used for a week is removed, if it is named like Mitts' own.

use crate::core::lock::FileLock;
use crate::core::owned_dir::{is_directory, is_file, numbered, OWNER_LOCK};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

const NAME: &str = ".mitts-deps";
/// Builds at the same time beyond this many get a directory of their own for one build.
const MOST: usize = 4;
/// The day each file was last used, one `<day> <name>` per line.
const USED: &str = ".used";
const KEPT_DAYS: u64 = 7;

/// Device and number of a file.
type FileKey = (u64, u64);

struct Held {
    /// Until the process ends: what it runs after the build (doctests) reads the files.
    _lock: FileLock,
    /// The file that is locked. Another one in its place belongs to somebody else: the target
    /// directory was removed in between, and a new build has made it again.
    owner: Option<FileKey>,
    in_use: bool,
    used: BTreeSet<String>,
}

static HELD: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<PathBuf, Held>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// The first directory that no other build has. `None` where the files would not be clones:
/// the store is on another volume.
pub(super) fn open(target_dir: &Path, profile: &str, cas_root: &Path) -> Option<PathBuf> {
    let profile_dir = std::path::absolute(target_dir.join(profile)).ok()?;
    fs::create_dir_all(&profile_dir).ok()?;
    let device = |dir: &Path| crate::core::file_id::of(dir).map(|id| id.dev);
    if device(&profile_dir)? != device(cas_root)? {
        return None;
    }
    let mut held = held();
    for n in 0..MOST {
        let dir = profile_dir.join(numbered(NAME, n));
        let owner = dir.join(OWNER_LOCK);
        if let Some(own) = held.get_mut(&dir) {
            if own.in_use {
                continue;
            }
            if own.owner.is_some() && own.owner == owner_of(&dir) {
                own.in_use = true;
                return Some(dir);
            }
            held.remove(&dir);
        }
        // One that is there without the file, or that a link leads to, is not Mitts' own.
        if fs::create_dir(&dir).is_err() && owner_of(&dir).is_none() {
            continue;
        }
        let lock = FileLock::try_acquire_exclusive(&owner);
        if let Ok(Some(lock)) = lock {
            let own = Held {
                _lock: lock,
                owner: owner_of(&dir),
                in_use: true,
                used: BTreeSet::new(),
            };
            held.insert(dir.clone(), own);
            return Some(dir);
        }
    }
    None
}

/// The lock file in `dir`, if both are what they seem and no links.
fn owner_of(dir: &Path) -> Option<FileKey> {
    let owner = dir.join(OWNER_LOCK);
    if !is_directory(dir) || !is_file(&owner) {
        return None;
    }
    crate::core::file_id::of(&owner).map(|id| id.key())
}

/// The directories in `profile_dir`.
pub(crate) fn dirs(profile_dir: &Path) -> Vec<PathBuf> {
    (0..MOST)
        .map(|n| profile_dir.join(numbered(NAME, n)))
        .filter(|dir| owner_of(dir).is_some())
        .collect()
}

/// Whether a build has already filled `dir`, so that this one finds most of its files there.
pub(super) fn is_filled(dir: &Path) -> bool {
    dir.join(USED).is_file()
}

/// Whether `dir` is such a directory; if so, this build uses its file `name`.
pub(super) fn uses(dir: &Path, name: &str) -> bool {
    let mut held = held();
    let own = held.get_mut(dir);
    let is_lasting = own.is_some();
    if let Some(own) = own.filter(|own| !own.used.contains(name)) {
        own.used.insert(name.to_string());
    }
    is_lasting
}

/// The build that had `dir` is over.
pub(super) fn close(dir: &Path) {
    let today = SystemTime::now().duration_since(UNIX_EPOCH);
    let today = today.map_or(0, |time| time.as_secs() / (24 * 3600));
    if let Some(own) = held().get_mut(dir) {
        own.in_use = false;
        note(dir, &std::mem::take(&mut own.used), today);
    }
}

/// Writes down that the files `used` were used `today` and removes those that were not used for
/// long. Most builds use what the last one did, on the same day, and have nothing to write.
fn note(dir: &Path, used: &BTreeSet<String>, today: u64) {
    let list = dir.join(USED);
    let text = fs::read_to_string(&list).unwrap_or_default();
    let mut days: BTreeMap<&str, u64> = text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(day, name)| Some((name, day.parse().ok()?)))
        .collect();
    if used
        .iter()
        .all(|name| days.get(name.as_str()) == Some(&today))
    {
        return;
    }
    days.extend(used.iter().map(|name| (name.as_str(), today)));
    let names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            used.contains(name) || crate::adapter::rust::target_versions::is_version(name)
        })
        .collect();
    let mut text = String::new();
    for name in &names {
        // A file nobody noted (the build was stopped) is as old as this list.
        let day = days.get(name.as_str()).copied().unwrap_or(today);
        if day + KEPT_DAYS < today {
            crate::core::unlink::removed(&dir.join(name));
        } else {
            text += &format!("{day} {name}\n");
        }
    }
    let new = dir.join(format!("{USED}.new"));
    if fs::write(&new, text).is_ok() {
        let _ = fs::rename(&new, &list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_goes_a_week_after_its_last_use() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let library = |name: &str| format!("lib{name}-0123456789abcdef.rlib");
        let use_them = |names: &[&str], day: u64| {
            note(dir, &names.iter().map(|name| library(name)).collect(), day)
        };
        let is_there = |name: &str| dir.join(library(name)).exists();
        for name in ["a", "b", "c"] {
            fs::write(dir.join(library(name)), "").unwrap();
        }
        fs::write(dir.join("notes.txt"), "").unwrap();
        use_them(&["a", "b"], 100);
        assert!(is_filled(dir));
        // Nothing new: the list stays as it is.
        let list = fs::read_to_string(dir.join(USED)).unwrap();
        use_them(&["a"], 100);
        assert_eq!(fs::read_to_string(dir.join(USED)).unwrap(), list);

        use_them(&["a"], 107);
        assert!(is_there("b") && is_there("c"));
        use_them(&["a"], 108);
        assert!(is_there("a") && !is_there("b") && !is_there("c"));
        use_them(&["a"], 200);
        assert!(dir.join("notes.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_of_somebody_else_is_not_used() {
        let temp = tempfile::tempdir().unwrap();
        let (profile_dir, other) = (temp.path().join("debug"), temp.path().join("other"));
        for dir in [&other, &profile_dir.join(numbered(NAME, 1))] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("keep"), "").unwrap();
        }
        fs::write(other.join(OWNER_LOCK), "").unwrap();
        std::os::unix::fs::symlink(&other, profile_dir.join(NAME)).unwrap();
        assert!(dirs(&profile_dir).is_empty());
        let dir = open(temp.path(), "debug", temp.path()).unwrap();
        assert_eq!(dir, profile_dir.join(numbered(NAME, 2)));
        close(&dir);
        assert_eq!(dirs(&profile_dir), [dir]);
        assert_eq!(fs::read_dir(&other).unwrap().count(), 2);
    }

    #[test]
    fn builds_at_the_same_time_have_directories_of_their_own() {
        let temp = tempfile::tempdir().unwrap();
        let open = || open(temp.path(), "debug", temp.path()).unwrap();
        let (first, second) = (open(), open());
        assert_eq!(first.file_name().unwrap(), NAME);
        assert_ne!(first, second);
        assert!(uses(&first, "liba-1.rlib"));
        assert!(!uses(temp.path(), "liba-1.rlib"));
        close(&first);
        assert_eq!(open(), first, "free again");
        close(&first);
        close(&second);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_somebody_has_put_in_the_place_is_not_taken_for_the_old_one() {
        let temp = tempfile::tempdir().unwrap();
        let open = || open(temp.path(), "debug", temp.path()).unwrap();
        let first = open();
        close(&first);
        // `mitts clean`, and another build that runs now.
        let away = temp.path().join("away");
        fs::rename(&first, &away).unwrap();
        fs::create_dir(&first).unwrap();
        let other = FileLock::try_acquire_exclusive(&first.join(OWNER_LOCK)).unwrap();
        assert!(other.is_some());
        let next = open();
        assert_ne!(next, first);
        close(&next);
        drop(other);
        let next = open();
        assert_eq!(next, first);
        close(&next);
        // A link to the directory whose lock this process had.
        fs::remove_dir_all(&first).unwrap();
        std::os::unix::fs::symlink(&away, &first).unwrap();
        assert_ne!(open(), first);
    }
}

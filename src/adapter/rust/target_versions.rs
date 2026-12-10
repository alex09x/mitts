/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `target/` holds the current version of each unit, not every version it ever built.
//!
//! The files Mitts puts in `<profile>/deps` and `<profile>/examples` carry the unit's key in
//! their names (`librand-<key>.rlib`), unlike Cargo's, whose names do not change with the
//! sources. Every new key (an edit, another toolchain or flags, a dependency, a Mitts
//! release) left one more file beside the old ones and nothing removed them: build hosts
//! filled their disks with 20 versions of one crate in one target. Older versions are never
//! needed there; what may be needed again lives in the cache.
//!
//! So after a build the other versions of the files it used are removed: two names are
//! versions of one file when they differ only in the key (`librand-<a>.rlib`,
//! `librand-<b>.d`). What the last build of each command used stays: `check`, `test` and
//! `build` compile with other settings, as under Cargo, and switching between them must not
//! put every file back each time. Files Cargo wrote into the same target (they have a
//! `.fingerprint` entry) are left alone. The rustc sessions in `mitts-incremental` follow
//! the same rule ([`sessions`]).
//!
//! A process that builds into a target holds it shared until it exits (`mitts run` lets go
//! when the program starts): it may still run a test executable that another build of other
//! settings replaces. Removal happens only when no other process holds the target; if one
//! does, the next build removes what is left.

mod sessions;

use crate::core::action_cache::CachedOutput;
use crate::core::lock::FileLock;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Held shared by every process that builds into the target, exclusively to remove files.
const RUN_LOCK: &str = ".mitts-run.lock";
/// What the last build of each command used, in the profile directory's store.
const STATE_DIR: &str = "versions";
/// The directories of a profile whose files carry the key in their names.
const VERSIONED_DIRS: [&str; 2] = ["deps", "examples"];

/// Names this process placed, per `deps`/`examples` directory: the first component under it.
static PLACED: Mutex<BTreeMap<PathBuf, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
/// The targets this process holds.
static HOLDS: Mutex<BTreeMap<PathBuf, FileLock>> = Mutex::new(BTreeMap::new());
/// The rustc sessions of each sessions directory when this process's build began.
static SESSIONS_BEFORE: Mutex<BTreeMap<PathBuf, sessions::Snapshot>> = Mutex::new(BTreeMap::new());

fn sessions_root(target_dir: &Path, release: bool) -> PathBuf {
    target_dir
        .join(super::profile::profile_dir(release))
        .join(super::compiler_args::incremental::SESSIONS_DIR)
}

/// At the start of a build into `target_dir`: holds it ([`hold`]) and notes its rustc
/// sessions, to tell afterwards which ones the build wrote.
pub fn begin(target_dir: &Path, release: bool) {
    hold(target_dir);
    let root = sessions_root(target_dir, release);
    let before = sessions::snapshot(&root);
    SESSIONS_BEFORE.lock().unwrap().insert(root, before);
}

/// Holds `target_dir` shared until the process exits or [`release_all`].
pub fn hold(target_dir: &Path) {
    let mut holds = HOLDS.lock().unwrap();
    if !holds.contains_key(target_dir) {
        if let Ok(lock) = FileLock::acquire_shared(&target_dir.join(RUN_LOCK)) {
            holds.insert(target_dir.to_path_buf(), lock);
        }
    }
}

/// Lets go of every target this process holds (`mitts run`, before the program starts).
pub fn release_all() {
    HOLDS.lock().unwrap().clear();
}

/// Records that this build placed or kept `outputs` (paths as an action cache entry names
/// them: a bare name is in `<profile>/deps`, anything else is relative to `target_dir`).
pub fn note(target_dir: &Path, release: bool, outputs: &[CachedOutput]) {
    let deps = super::split_debuginfo::deps_dir(target_dir, release);
    let mut placed = PLACED.lock().unwrap();
    for out in outputs {
        let path = if out.relative_path.components().count() > 1 {
            std::path::absolute(target_dir.join(&out.relative_path))
                .unwrap_or_else(|_| target_dir.join(&out.relative_path))
        } else {
            deps.join(&out.relative_path)
        };
        if let Some((dir, name)) = versioned_dir_and_name(&path) {
            placed.entry(dir).or_default().insert(name);
        }
    }
}

/// The `deps`/`examples` directory `path` lies in and its name there (`app-<key>.dSYM` for
/// a file inside that bundle).
fn versioned_dir_and_name(path: &Path) -> Option<(PathBuf, String)> {
    let parts: Vec<Component> = path.components().collect();
    let at = parts
        .iter()
        .rposition(|c| VERSIONED_DIRS.iter().any(|d| c.as_os_str() == *d))?;
    let name = parts.get(at + 1)?.as_os_str().to_str()?.to_string();
    Some((parts[..=at].iter().collect(), name))
}

/// `name` up to its first dot when it ends in a `-<16 hex digits>` key: `librand-<key>` for
/// `librand-<key>.rlib`, `.d`, `.rmeta` or `.dSYM`.
fn versioned_stem(name: &str) -> Option<&str> {
    let stem = name.split('.').next()?;
    let (head, key) = stem.rsplit_once('-')?;
    (!head.is_empty() && key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(stem)
}

fn head(stem: &str) -> &str {
    stem.rsplit_once('-').map_or(stem, |(head, _)| head)
}

fn key(stem: &str) -> &str {
    stem.rsplit_once('-').map_or("", |(_, key)| key)
}

/// After a build in `mode` into `target_dir`: records what it used and, when no other
/// process holds the target, removes the versions of those files it did not use (and the
/// rustc sessions its compiles replaced). The bytes freed.
pub fn prune_after_build(target_dir: &Path, release: bool, mode: &str) -> u64 {
    let mode: String = mode.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let target_abs = std::path::absolute(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    let used: Vec<(PathBuf, BTreeSet<String>)> = {
        let mut placed = PLACED.lock().unwrap();
        let mine: Vec<PathBuf> = placed
            .keys()
            .filter(|dir| dir.starts_with(&target_abs))
            .cloned()
            .collect();
        mine.into_iter()
            .filter_map(|dir| placed.remove_entry(&dir))
            .collect()
    };
    for (dir, names) in &used {
        record(dir, &mode, names);
    }
    let sessions_root = sessions_root(target_dir, release);
    let before = SESSIONS_BEFORE.lock().unwrap().remove(&sessions_root);
    if let Some(before) = before {
        sessions::record(&sessions_root, &mode, &before);
    }

    // Our own hold would make us look busy to ourselves.
    HOLDS.lock().unwrap().remove(target_dir);
    let alone = FileLock::try_acquire_exclusive(&target_dir.join(RUN_LOCK))
        .ok()
        .flatten();
    let mut freed = 0;
    if alone.is_some() {
        for (dir, names) in &used {
            freed += prune_dir(dir, names);
        }
        freed += sessions::prune(&sessions_root);
    }
    drop(alone);
    hold(target_dir);
    freed
}

fn state_file(dir: &Path, mode: &str) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    Some(state_dir(dir)?.join(format!("{name}-{mode}")))
}

fn state_dir(dir: &Path) -> Option<PathBuf> {
    Some(dir.parent()?.join(super::member_store::DIR).join(STATE_DIR))
}

fn record(dir: &Path, mode: &str, names: &BTreeSet<String>) {
    let Some(file) = state_file(dir, mode) else {
        return;
    };
    let stems: BTreeSet<&str> = names.iter().filter_map(|n| versioned_stem(n)).collect();
    let text: String = stems.iter().map(|s| format!("{s}\n")).collect();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(file, text);
}

/// The stems the last build of any command used in `dir`.
fn kept(dir: &Path) -> HashSet<String> {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return HashSet::new();
    };
    let prefix = format!("{name}-");
    fs::read_dir(state_dir(dir).unwrap_or_default())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .flat_map(|text| {
            text.lines()
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The keys of what Cargo built in this profile directory (`.fingerprint/<name>-<key>`).
fn cargo_keys(dir: &Path) -> HashSet<String> {
    let fingerprints = dir.parent().map(|p| p.join(".fingerprint"));
    fingerprints
        .and_then(|f| fs::read_dir(f).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            versioned_stem(&name).map(|stem| key(stem).to_string())
        })
        .collect()
}

/// Removes from `dir` every version of the files in `used` that no command's last build
/// used. The bytes freed.
fn prune_dir(dir: &Path, used: &BTreeSet<String>) -> u64 {
    let used_stems: Vec<&str> = used.iter().filter_map(|n| versioned_stem(n)).collect();
    let heads: HashSet<&str> = used_stems.iter().map(|s| head(s)).collect();
    if heads.is_empty() {
        return 0;
    }
    let mut keep = kept(dir);
    keep.extend(used_stems.iter().map(|s| s.to_string()));
    let cargo = cargo_keys(dir);
    let mut freed = 0;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = versioned_stem(&name) else {
            continue;
        };
        if keep.contains(stem) || !heads.contains(head(stem)) || cargo.contains(key(stem)) {
            continue;
        }
        freed += remove(&entry.path());
    }
    freed
}

/// Removes a file or a directory; the bytes it held, 0 when it could not be removed.
fn remove(path: &Path) -> u64 {
    let size = size_of(path);
    let gone = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            super::build_script_cas::remove_dir_all_readonly_safe(path).is_ok()
        }
        Ok(_) => remove_file(path),
        Err(_) => false,
    };
    if gone {
        size
    } else {
        0
    }
}

fn remove_file(path: &Path) -> bool {
    #[cfg(not(unix))]
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
    fs::remove_file(path).is_ok()
}

fn size_of(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| size_of(&e.path()))
            .sum(),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests;

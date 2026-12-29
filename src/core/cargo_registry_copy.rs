/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a package Cargo unpacked under `$CARGO_HOME/registry/src` is still what the
//! archive held.
//!
//! Cargo builds a registry package from that directory as it finds it, so a file edited
//! there by hand (a stubbed build helper, a patched manifest) is built by Cargo. Mitts does
//! the same, but such a copy is no longer the published package: it must not be copied
//! into the shared source store, and its units are keyed by their actual files like a path
//! dependency, never by name and version.
//!
//! Cargo writes `.cargo-ok` after the last file is unpacked, so every entry of an untouched
//! copy changed before that marker (`lstat`, so a replaced symlink counts too). Editing,
//! adding, removing or `chmod`-ing a file moves the status-change time of the file or of
//! its directory past it, and no tool can set that time back.
//! A copy whose mtimes moved is then compared with Cargo's archive of the package
//! (`cargo_registry_verify`): only different files make it an edited copy.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The marker Cargo writes once a package is fully unpacked.
pub const CARGO_OK_MARKER: &str = ".cargo-ok";

mod built;
pub use built::forget;

/// What is known of a copy.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Every file was looked at: whether the copy is untouched.
    Seen(bool),
    /// The target directory was built with it ([`Built`]).
    Built,
    /// It was taken for untouched on that account, and is edited. The plan stays as it was made.
    Edited,
}

static STATES: Mutex<Option<HashMap<PathBuf, State>>> = Mutex::new(None);
/// The record of the target directory that is being built.
static BUILT: Mutex<built::Copies> = Mutex::new(built::Copies::new());

/// While it lives, the copies `target_dir` was built with are taken for untouched.
pub struct Built {
    target_dir: PathBuf,
}

impl Built {
    pub fn in_target(target_dir: &Path) -> Self {
        *copies_built() = built::load(target_dir);
        let target_dir = target_dir.to_path_buf();
        Self { target_dir }
    }

    /// Whether the plan, which has the packages in `dirs`, has to be made again: one of them was
    /// not used here before, and somebody has edited it.
    pub fn plan_is_wrong<'a>(&self, dirs: impl Iterator<Item = &'a Path>) -> bool {
        let is_new = |dir: &&Path| {
            let copies = copies_built();
            copies.get(*dir).is_some_and(|copy| !copy.is_used)
        };
        let is_wrong = dirs.filter(is_new).any(|dir| !confirm(dir));
        if is_wrong {
            copies_built().clear();
        }
        is_wrong
    }

    /// The build has succeeded with the packages in `dirs`, or it has failed (`None`): then
    /// somebody may edit a copy to make it work.
    pub fn end<'a>(self, dirs: Option<impl Iterator<Item = &'a Path>>) {
        let Some(dirs) = dirs else {
            return built::forget(&self.target_dir);
        };
        let used: HashSet<&Path> = dirs.collect();
        let states = STATES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let before = copies_built().clone();
        let mut copies = before.clone();
        for (dir, state) in states.unwrap_or_default() {
            let is_used = used.contains(dir.as_path());
            if state == State::Edited {
                // From now on its own files are its key.
                copies.remove(&dir);
            } else if let Some(copy) = copies.get_mut(&dir).filter(|_| state == State::Built) {
                copy.is_used |= is_used;
            } else if state == State::Seen(true) {
                if let Some(stamps) = built::stamps(&dir) {
                    copies.insert(dir, built::Copy { stamps, is_used });
                }
            }
        }
        if copies != before {
            built::save(&self.target_dir, &copies);
        }
    }
}

impl Drop for Built {
    fn drop(&mut self) {
        copies_built().clear();
    }
}

fn copies_built() -> std::sync::MutexGuard<'static, built::Copies> {
    BUILT.lock().unwrap_or_else(|e| e.into_inner())
}

fn state(dir: &Path) -> Option<State> {
    let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    states.as_ref()?.get(dir).copied()
}

fn look(dir: &Path) -> State {
    let stamps = copies_built().get(dir).map(|copy| copy.stamps);
    match stamps.is_some() && built::stamps(dir) == stamps {
        true => State::Built,
        false => State::Seen(check(dir)),
    }
}

/// Whether what was compiled from `dir` may go into the shared cache as the published package:
/// looks at every file if that has not been done for this build.
pub fn confirm(dir: &Path) -> bool {
    match state(dir) {
        Some(State::Built) => {
            let is_untouched = check(dir);
            let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
            let states = states.get_or_insert_with(HashMap::new);
            let found = match is_untouched {
                true => State::Seen(true),
                false => State::Edited,
            };
            states.insert(dir.to_path_buf(), found);
            is_untouched
        }
        Some(State::Edited) => false,
        Some(State::Seen(is_untouched)) => is_untouched,
        None => true,
    }
}

/// Forgets what earlier plans in this process found; called when a plan starts.
pub fn reset() {
    super::cargo_registry_verify::reset();
    *STATES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// True when `dir` holds Cargo's marker and nothing in it changed after the unpack.
/// A directory without the marker is not a finished Cargo copy: false.
pub fn is_pristine(dir: &Path) -> bool {
    if let Some(known) = state(dir) {
        return known != State::Seen(false);
    }
    let found = look(dir);
    STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(dir.to_path_buf(), found);
    found != State::Seen(false)
}

/// Checks many copies at once (a plan's registry packages), so the walks of a large graph
/// overlap instead of running one after another during lookup.
pub fn prime(dirs: &[PathBuf]) {
    let todo: Vec<&PathBuf> = {
        let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
        dirs.iter()
            .filter(|d| states.as_ref().is_none_or(|m| !m.contains_key(*d)))
            .collect()
    };
    if todo.is_empty() {
        return;
    }
    // APFS serialises directory reads beyond a few threads (16 threads walked a full
    // registry three times slower than 4).
    let cap = if cfg!(target_os = "macos") { 4 } else { 16 };
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, cap)
        .min(todo.len());
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let found: Mutex<Vec<(PathBuf, State)>> = Mutex::new(Vec::with_capacity(todo.len()));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(dir) = todo.get(i) else { break };
                let state = look(dir);
                found
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(((*dir).clone(), state));
            });
        }
    });
    let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    states
        .get_or_insert_with(HashMap::new)
        .extend(found.into_inner().unwrap_or_else(|e| e.into_inner()));
}

/// True when `dir` is a finished Cargo copy with something changed after the unpack.
pub fn is_edited(dir: &Path) -> bool {
    dir.join(CARGO_OK_MARKER).is_file() && !is_pristine(dir)
}

/// When the entry last changed. On Unix the status-change time: every write, rename,
/// link and `chmod` moves it, and unlike the mtime nothing can set it back (`touch -r`,
/// `cp -p`, a restore that keeps timestamps). Elsewhere the mtime.
pub(crate) fn stamp(meta: &fs::Metadata) -> u128 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let secs = u128::try_from(meta.ctime()).unwrap_or(0);
        let nanos = u128::try_from(meta.ctime_nsec()).unwrap_or(0);
        secs * 1_000_000_000 + nanos
    }
    #[cfg(not(unix))]
    {
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map_or(u128::MAX, |d| d.as_nanos())
    }
}

/// The owner's execute bit: a build helper that lost it no longer runs.
pub(crate) fn executable(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o100 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn check(dir: &Path) -> bool {
    let Ok(unpacked) = fs::metadata(dir.join(CARGO_OK_MARKER)).map(|m| stamp(&m)) else {
        return false;
    };
    // The package directory itself: a removed top-level file leaves only that trace.
    let top_changed = fs::symlink_metadata(dir).map_or(true, |m| stamp(&m) > unpacked);
    if !top_changed && !changed_after(dir, true, unpacked) {
        return true;
    }
    // Rewritten files are not yet different files: compare with Cargo's archive.
    let mut entries = Vec::new();
    collect(dir, Path::new(""), &mut entries)
        && super::cargo_registry_verify::matches_published(dir, &entries)
}

fn collect(dir: &Path, rel: &Path, out: &mut Vec<super::cargo_registry_verify::Entry>) -> bool {
    let Ok(read) = fs::read_dir(dir) else {
        return false;
    };
    for entry in read {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        if rel.as_os_str().is_empty() && name == CARGO_OK_MARKER {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            return false;
        };
        let child = rel.join(&name);
        let kind = meta.file_type();
        // Only the archive can be used for sharing when the unpacked copy has
        // extra build output. No need to walk gigabytes of it to decide that.
        if kind.is_dir() && child == Path::new("target") {
            out.push(super::cargo_registry_verify::Entry {
                rel: child,
                path: entry.path(),
                stamp_ns: stamp(&meta),
                len: meta.len(),
                is_file: false,
                is_symlink: false,
                executable: false,
            });
            continue;
        }
        if kind.is_dir() {
            if !collect(&entry.path(), &child, out) {
                return false;
            }
            continue;
        }
        // A FIFO, socket or device is never part of a published package.
        if !kind.is_file() && !kind.is_symlink() {
            return false;
        }
        out.push(super::cargo_registry_verify::Entry {
            rel: child,
            path: entry.path(),
            stamp_ns: stamp(&meta),
            len: meta.len(),
            is_file: kind.is_file(),
            is_symlink: kind.is_symlink(),
            executable: executable(&meta),
        });
    }
    true
}

/// Any entry changed after `unpacked`; only the package root's `.cargo-ok` is Cargo's
/// (a package may ship a file of that name deeper down).
fn changed_after(dir: &Path, root: bool, unpacked: u128) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        if root && entry.file_name() == CARGO_OK_MARKER {
            continue;
        }
        // Relative to the open directory and without following a symlink.
        let Ok(meta) = entry.metadata() else {
            return true;
        };
        if stamp(&meta) > unpacked {
            return true;
        }
        if meta.is_dir() && changed_after(&entry.path(), false, unpacked) {
            return true;
        }
    }
    false
}

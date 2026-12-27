/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Removal of the versions a build replaced in a project's store.
//!
//! A build that compiled nothing replaced nothing, so nothing is read. A build that did looks at
//! the objects of the entries it removed and at those it stored itself. The whole store, with a
//! directory or three per object, is read once a day, for what an interrupted build left: read
//! after every build, it cost up to half a second on macOS.

use super::records::{self, Records};
use super::{read_entries, remove_file, shape, unused_for, MemberStore};
use crate::adapter::rust::dag_unit_publish::artifact_disambiguator;
use crate::core::action_cache::{ActionCache, ActionCacheEntry};
use crate::core::cas::ContentAddressedStore;
use crate::core::lock::FileLock;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// Touched by a reading of the whole store.
const SWEPT: &str = ".swept";
/// Left by a build that could not prune because another one used the store.
const PENDING: &str = ".prune-pending";
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// What [`prune`] removed and what the remaining entries name.
pub(super) struct Pruned {
    pub freed: u64,
    /// Outputs (relative paths) of the removed entries.
    pub replaced: Vec<PathBuf>,
    /// Outputs of the entries that stay.
    pub kept: HashSet<PathBuf>,
    /// The keys of those entries.
    pub keys: HashSet<String>,
}

/// The cleaning of each store that goes on beside what the process does next, by the store's
/// directory.
static GOING_ON: Mutex<Vec<(PathBuf, JoinHandle<u64>)>> = Mutex::new(Vec::new());

/// Waits until the stores of `target_dir` are cleaned. The list stays locked, so that whoever
/// asks meanwhile waits too.
pub fn finish(target_dir: &Path) {
    let mut going_on = GOING_ON.lock().unwrap_or_else(|e| e.into_inner());
    let (ours, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *going_on)
        .into_iter()
        .partition(|(root, _)| root.starts_with(target_dir));
    *going_on = others;
    for (_, cleaning) in ours {
        let _ = cleaning.join();
    }
}

impl MemberStore {
    /// [`Self::prune_after_build`] beside what comes next: the state of the project is written
    /// down, or the tests run. A build of 100 test executables replaces as many, and removing
    /// them takes 0.4 s. [`finish`] waits for it.
    pub fn prune_beside(self, mode: &str) {
        let (root, mode) = (self.root().to_path_buf(), mode.to_string());
        let cleaning = std::thread::spawn(move || self.prune_after_build(&mode));
        let mut going_on = GOING_ON.lock().unwrap_or_else(|e| e.into_inner());
        going_on.push((root, cleaning));
    }

    /// After a build in `mode` (build, test, check...): removes the versions this build
    /// replaced. What the last build of each other mode used stays: `mitts test` compiles
    /// the crates under other keys than `mitts build`, and switching between the two must
    /// not rebuild them each time. Skipped while another build uses the store (its next
    /// build prunes). The bytes freed.
    pub fn prune_after_build(mut self, mode: &str) -> u64 {
        let used = self.ac.used_keys();
        let stored = self.cas.stored();
        let mode: String = mode.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let list = self.root.join(format!("used-{mode}"));
        let mut lines: Vec<&str> = used.iter().map(String::as_str).collect();
        lines.sort_unstable();
        let lines = lines.join("\n") + "\n";
        let pending = self.root.join(PENDING);
        if stored.is_empty()
            && !pending.exists()
            && fs::read_to_string(&list).is_ok_and(|last| last == lines)
        {
            return 0;
        }
        drop(self.lease.take());
        let Ok(Some(_alone)) = FileLock::try_acquire_exclusive(&self.root.join(".lock")) else {
            let _ = fs::write(&pending, "");
            return 0;
        };
        let _ = fs::write(&list, lines);
        let mut keep = used.clone();
        for path in fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("used-"))
            {
                let text = fs::read_to_string(&path).unwrap_or_default();
                keep.extend(text.lines().filter(|l| !l.is_empty()).map(String::from));
            }
        }
        // Nobody else uses the store, so nobody waits for a unit in it.
        for lock in self.ac.take_locks() {
            records::remove(self.ac.locks_dir(), &lock);
        }
        let swept = self.root.join(SWEPT);
        // Another build's objects are unknown here, so a pending removal reads everything too.
        let sweep = pending.exists() || !swept_recently(&swept, SystemTime::now());
        let pruned = prune(
            &self.cas,
            &self.ac,
            &used,
            &keep,
            (!sweep).then_some(&stored),
        );
        let records = Records::load(&self.root, &self.cas, &self.ac);
        if sweep {
            remove_strays(&self.cas, &self.ac, &records.files());
            let _ = fs::write(&swept, "");
            let _ = fs::remove_file(&pending);
        }
        records.keep(&pruned.keys);
        if let Some(profile_dir) = self.root.parent() {
            crate::adapter::rust::debug_map::objects::prune(profile_dir, &pruned.keys);
        }
        pruned.freed + self.remove_replaced_outputs(&pruned)
    }

    /// The files the replaced versions left in the profile directory. Their names carry the
    /// version (`libcore-<hash>.rlib`), so each edit would leave one more beside the new one:
    /// unlike Cargo, whose names do not change with the sources. A file is removed once no
    /// remaining entry names it.
    fn remove_replaced_outputs(&self, pruned: &Pruned) -> u64 {
        let Some(profile_dir) = self.root.parent() else {
            return 0;
        };
        let Some(target_dir) = profile_dir.parent() else {
            return 0;
        };
        let place = |rel: &Path| -> PathBuf {
            if rel.components().count() > 1 {
                target_dir.join(rel)
            } else {
                profile_dir.join("deps").join(rel)
            }
        };
        let kept: HashSet<PathBuf> = pruned.kept.iter().map(|rel| place(rel)).collect();
        let dependencies = crate::adapter::rust::build_deps::lasting_dirs(profile_dir);
        let mut freed = 0;
        for rel in &pruned.replaced {
            let path = place(rel);
            if kept.contains(&path) {
                continue;
            }
            for dir in dependencies
                .iter()
                .filter(|_| rel.components().count() == 1)
            {
                remove_file(&dir.join(rel));
            }
            let size = fs::metadata(&path).map_or(0, |m| m.len());
            if remove_file(&path) {
                freed += size;
            }
        }
        freed
    }
}

fn swept_recently(marker: &Path, now: SystemTime) -> bool {
    fs::metadata(marker)
        .and_then(|m| m.modified())
        .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age < SWEEP_INTERVAL))
}

/// Removes every entry whose unit this build (`used`) built or restored in another version
/// (same unit, same [`shape`]) unless it is in `keep` (what the last build of each mode
/// used), then the objects and named artifacts no remaining entry uses: among the removed
/// entries' objects and `stored`, or in the whole store when that is `None`.
pub(super) fn prune(
    cas: &ContentAddressedStore,
    ac: &ActionCache,
    used: &HashSet<String>,
    keep: &HashSet<String>,
    stored: Option<&HashSet<String>>,
) -> Pruned {
    let entries = read_entries(ac);
    let mut groups: HashMap<(&str, BTreeSet<String>), Vec<usize>> = HashMap::new();
    for (i, (_, e)) in entries.iter().enumerate() {
        groups
            .entry((e.action_id.as_str(), shape(e)))
            .or_default()
            .push(i);
    }
    let mut removed = vec![false; entries.len()];
    for members in groups.values() {
        if members
            .iter()
            .any(|&i| used.contains(&entries[i].1.action_key))
        {
            for &i in members {
                if !keep.contains(&entries[i].1.action_key) {
                    removed[i] = fs::remove_file(&entries[i].0).is_ok();
                    if removed[i] {
                        crate::core::cache_layout::trim(ac.root(), &entries[i].0);
                    }
                }
            }
        }
    }
    let outputs = |gone: bool| {
        entries
            .iter()
            .zip(&removed)
            .filter(move |(_, removed)| **removed == gone)
            .flat_map(|((_, e), _)| &e.outputs)
    };
    let kept: HashSet<&str> = outputs(false).map(|o| o.cas_hash.as_str()).collect();

    let objects = cas.root().join("objects");
    let candidates: Vec<PathBuf> = match stored {
        Some(stored) => outputs(true)
            .map(|o| o.cas_hash.as_str())
            .chain(stored.iter().map(String::as_str))
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|hash| cas.object_path(hash))
            .collect(),
        None => crate::core::cache_layout::entries(&objects)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect(),
    };
    let (mut freed, mut any) = (0, stored.is_none());
    for path in candidates {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if kept.contains(name) {
            continue;
        }
        let size = fs::metadata(&path).map_or(0, |m| m.len());
        if remove_file(&path) {
            crate::core::cache_layout::trim(&objects, &path);
            freed += size;
            any = true;
        }
    }
    if any || removed.contains(&true) {
        let stays = entries.iter().zip(&removed).filter(|(_, gone)| !**gone);
        let version = |((_, entry), _): (&(PathBuf, ActionCacheEntry), _)| {
            let key = entry.action_key.split(":ws_leak:").next()?;
            let name = artifact_disambiguator(key.strip_suffix(":check").unwrap_or(key), None);
            name.get(..16).map(str::to_string)
        };
        remove_orphaned_names(cas, &kept, &stays.filter_map(version).collect());
    }
    if stored.is_none() {
        remove_unused_records(cas, ac);
    }
    let stays = entries.iter().zip(&removed).filter(|(_, gone)| !**gone);
    Pruned {
        freed,
        keys: stays.map(|((_, e), _)| e.action_key.clone()).collect(),
        replaced: outputs(true).map(|o| o.relative_path.clone()).collect(),
        kept: outputs(false).map(|o| o.relative_path.clone()).collect(),
    }
}

/// Named artifacts whose object is gone, or whose name has none of `versions`: a crate that comes
/// out the same after an edit of another one has a new name for the same object.
fn remove_orphaned_names(
    cas: &ContentAddressedStore,
    kept: &HashSet<&str>,
    versions: &HashSet<String>,
) {
    let dirs = ["artifacts", "artifacts-meta"].map(|d| cas.root().join(d));
    for dir in dirs.iter().filter(|dir| records::is_own(dir)) {
        for path in fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            let sidecar = dir.join(format!(".{name}.cas_hash"));
            let version = name
                .split('.')
                .next()
                .and_then(|stem| stem.rsplit_once('-'));
            let is_old = version.is_some_and(|(_, version)| {
                let is_version =
                    version.len() == 16 && version.bytes().all(|b| b.is_ascii_hexdigit());
                is_version && !versions.contains(version)
            });
            let orphaned = is_old
                || match fs::read_to_string(&sidecar) {
                    Ok(hash) => !kept.contains(hash.trim()),
                    // Without a sidecar the name is a link to its object: alone, it is orphaned.
                    Err(_) => crate::core::file_id::of(&path).is_some_and(|id| id.nlink <= 1),
                };
            if orphaned && remove_file(&path) {
                let _ = remove_file(&sidecar);
            }
        }
    }
}

/// The small files of no entry, which an interrupted build or a version before 0.6.12 has left:
/// after a week, for they may be of a build whose records were not written.
fn remove_strays(cas: &ContentAddressedStore, ac: &ActionCache, known: &HashSet<PathBuf>) {
    let now = SystemTime::now();
    let dirs = [
        (cas.root().join("metadata"), &["toml"][..]),
        (ac.root().join("ws_leak"), &[""]),
        (ac.locks_dir().to_path_buf(), &["lock", "manifest.lock"]),
    ];
    for (dir, ends) in dirs {
        let entries = records::is_own(&dir).then(|| crate::core::cache_layout::entries(&dir));
        let files = entries.into_iter().flatten().flatten().flatten();
        for file in files.map(|e| e.path()).collect::<Vec<_>>() {
            // A file of somebody else has another name.
            let name = file.file_name().and_then(|name| name.to_str());
            let (key, end) =
                name.map_or(("", ""), |name| name.split_once('.').unwrap_or((name, "")));
            let is_ours = crate::core::cache_layout::levels(key).is_some() && ends.contains(&end);
            if is_ours && !known.contains(&file) && unused_for(&file, now) {
                records::remove(&dir, &file);
            }
        }
    }
}

/// Manifests and build-script results are small; those unused for a week go.
fn remove_unused_records(cas: &ContentAddressedStore, ac: &ActionCache) {
    let now = SystemTime::now();
    for path in crate::core::cache_layout::entries(ac.manifest_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        if unused_for(&path, now) && fs::remove_file(&path).is_ok() {
            crate::core::cache_layout::trim(&ac.manifest_dir(), &path);
        }
    }
    for base in fs::read_dir(cas.root().join("build_scripts"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        let runs: Vec<PathBuf> = fs::read_dir(&base)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        let all_unused = runs.iter().all(|run| {
            let last_used = run.join(".last_used");
            unused_for(if last_used.exists() { &last_used } else { run }, now)
        });
        if all_unused {
            let _ = crate::adapter::rust::build_script_cas::remove_dir_all_readonly_safe(&base);
        }
    }
}

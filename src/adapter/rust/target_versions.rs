/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `target/` holds one version of each file: the one the last build used.
//!
//! The files Mitts puts in `<profile>/deps` and `<profile>/examples` carry the unit's key in
//! their names (`librand-<key>.rlib`), unlike Cargo's, whose names do not change with the
//! sources. Every new key (an edit, another toolchain or flags, a dependency, a Mitts
//! release) left one more file beside the old ones and nothing removed them: build hosts
//! filled their disks with 20 versions of one crate in one target. An older version is never
//! needed there; whatever is needed again comes back from the cache.
//!
//! So after a build every other version of the files it used is removed: two names are
//! versions of one file when they differ only in the key (`librand-<a>.rlib`,
//! `librand-<b>.d`); the object files rustc keeps for debug info on macOS are versions when
//! they come from another compile of the same crate ([`version_of`]). Files Cargo wrote into
//! the same target (they have a `.fingerprint` entry) are left alone. The rustc sessions in
//! `mitts-incremental` follow the same rule ([`sessions`]).
//!
//! A process holds the target shared while it builds into it and, for `mitts test` and
//! `mitts coverage`, until its test executables have run ([`TestRun`]), without letting go in
//! between: another build must not remove one of them in the meantime. The hold is a lock file
//! in the target directory, so it is not kept longer: on Windows an open file keeps the
//! directory from being removed. A process cleans when it lets go, only if no other process
//! holds the target and no other build of the same process is still running; if one is, the
//! one that lets go last removes what is left. A process never removes a file it used itself,
//! nor anything whose real location is outside the target (a `deps` linked elsewhere).

mod sessions;

use crate::core::action_cache::CachedOutput;
use crate::core::lock::FileLock;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Held shared by every process that builds into the target, exclusively to remove files.
pub const RUN_LOCK: &str = ".mitts-run.lock";
/// The directories of a profile whose files carry the key in their names.
const VERSIONED_DIRS: [&str; 2] = ["deps", "examples"];

/// Names this process placed, per `deps`/`examples` directory (the first component under
/// it), for as long as it runs.
static PLACED: Mutex<BTreeMap<PathBuf, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
/// The targets this process builds into.
static TARGETS: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct Held {
    /// The shared hold on the target's run lock.
    lock: Option<FileLock>,
    /// Builds of this process into the target that have begun and not ended.
    active: usize,
    /// Ended builds whose executables this process runs now (`mitts test`), until [`release`].
    runs: usize,
    /// The rustc sessions directory and its sessions when the first of them began; kept until
    /// the process cleans.
    sessions: Option<(PathBuf, sessions::Snapshot)>,
}

fn shared_hold(target_dir: &Path) -> Option<FileLock> {
    FileLock::acquire_shared(&target_dir.join(RUN_LOCK)).ok()
}

fn sessions_root(target_dir: &Path, release: bool) -> PathBuf {
    target_dir
        .join(super::profile::profile_dir(release))
        .join(super::compiler_args::incremental::SESSIONS_DIR)
}

/// A build into a target, from [`begin`]: [`Build::end`] after it removes the old versions;
/// dropped without that (the build failed early), it only counts as ended.
pub struct Build {
    target_dir: PathBuf,
    ended: bool,
}

impl Build {
    /// See [`prune_after_build`]; `keep_hold` when the process runs what it built next
    /// (`mitts test`), until [`release`]. The bytes freed.
    pub fn end(mut self, keep_hold: bool) -> u64 {
        self.ended = true;
        prune_after_build(&self.target_dir, keep_hold)
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        if let Some(held) = TARGETS.lock().unwrap().get_mut(&self.target_dir) {
            held.active = held.active.saturating_sub(1);
            if held.active == 0 && held.runs == 0 {
                held.lock = None;
                held.sessions = None;
            }
        }
    }
}

/// The test executables of a `mitts test` or `mitts coverage` running from `target_dir`:
/// dropped, however the command returns, it lets go of the target ([`release`]).
pub struct TestRun(PathBuf);

impl TestRun {
    pub fn of(target_dir: &Path) -> Self {
        Self(target_dir.to_path_buf())
    }
}

impl Drop for TestRun {
    fn drop(&mut self) {
        release(&self.0);
    }
}

/// At the start of a build into `target_dir`: holds it, and notes its rustc sessions to tell
/// afterwards which ones the builds wrote.
pub fn begin(target_dir: &Path, release: bool) -> Build {
    start(target_dir, release);
    Build {
        target_dir: target_dir.to_path_buf(),
        ended: false,
    }
}

fn start(target_dir: &Path, release: bool) {
    let mut targets = TARGETS.lock().unwrap();
    let held = targets.entry(target_dir.to_path_buf()).or_default();
    if held.lock.is_none() {
        held.lock = shared_hold(target_dir);
    }
    if held.sessions.is_none() {
        let root = sessions_root(target_dir, release);
        let before = sessions::snapshot(&root);
        held.sessions = Some((root, before));
    }
    held.active += 1;
}

/// Lets go of `target_dir` once the executables of a `mitts test` have run and cleans it
/// ([`let_go`]), unless a build of this process is still running into it. The bytes freed.
fn release(target_dir: &Path) -> u64 {
    let mut targets = TARGETS.lock().unwrap();
    let Some(held) = targets.get_mut(target_dir) else {
        return 0;
    };
    held.runs = held.runs.saturating_sub(1);
    let_go(target_dir, held)
}

/// Records that this build placed or kept `outputs` (paths as an action cache entry names
/// them: a bare name is in `<profile>/deps`, anything else is relative to `target_dir`).
pub fn note(target_dir: &Path, release: bool, outputs: &[CachedOutput]) {
    let deps = super::split_debuginfo::deps_dir(target_dir, release);
    let mut placed = PLACED.lock().unwrap();
    for out in outputs {
        // Split debug-info objects are stored under their own prefix and placed in `deps`.
        let object = out
            .relative_path
            .strip_prefix(super::split_debuginfo::PREFIX)
            .ok()
            .filter(|rel| rel.components().count() == 1)
            .filter(|rel| rel.extension().is_some_and(|e| e == "o" || e == "dwo"));
        let path = if let Some(rel) = object {
            deps.join(rel)
        } else if out.relative_path.components().count() > 1 {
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

/// What a name is a version of, and which version: (`librand`, `<key>`) for
/// `librand-<key>.rlib`. The object files rustc leaves in `deps` for debug info
/// (`app.<codegen unit>.<session>.rcgu.o` on macOS, `.rcgu.dwo` with split DWARF) are told
/// apart by the compile they come from, whose name is their last part: a program's carry no
/// key, and a library's (`app-<key>.<codegen unit>...`) one that an edit does not change.
///
/// Before 0.6.9 the unit tests of a program were the crate `app_bin_test`, without a key in
/// the names of their files, which are old versions of the present `app-bintest-<key>...`.
fn version_of(name: &str) -> Option<(String, String)> {
    let stem = versioned_stem(name);
    let compile = name
        .strip_suffix(".rcgu.o")
        .or_else(|| name.strip_suffix(".rcgu.dwo"))
        .and_then(crate_and_session);
    match (compile, stem) {
        (Some((_, session)), Some(stem)) => Some((
            format!("{}-.rcgu", head(stem)),
            format!("{}.{session}", key(stem)),
        )),
        (Some((krate, session)), None) => Some((
            match krate.strip_suffix("_bin_test") {
                Some(program) => format!("{program}-bintest-.rcgu"),
                None => format!("{krate}.rcgu"),
            },
            session.to_string(),
        )),
        (None, Some(stem)) => Some((head(stem).to_string(), key(stem).to_string())),
        (None, None) => name
            .strip_suffix("_bin_test.pdb")
            .map(|program| (format!("{program}-bintest"), String::new())),
    }
}

/// `<crate>.<codegen unit>.<session>`, the name of an object without its extensions.
fn crate_and_session(object: &str) -> Option<(&str, &str)> {
    let mut parts = object.split('.');
    let (krate, cgu, session) = (parts.next()?, parts.next()?, parts.next()?);
    let whole = parts.next().is_none() && [krate, cgu, session].iter().all(|p| !p.is_empty());
    whole.then_some((krate, session))
}

/// After a build into `target_dir`: counts it as ended and, unless the process still needs
/// the target ([`let_go`]), cleans it. The bytes freed.
fn prune_after_build(target_dir: &Path, keep_hold: bool) -> u64 {
    let mut targets = TARGETS.lock().unwrap();
    let Some(held) = targets.get_mut(target_dir) else {
        return 0;
    };
    held.active = held.active.saturating_sub(1);
    if keep_hold {
        held.runs += 1;
    }
    let_go(target_dir, held)
}

/// When no build of this process runs into the target and none of its test executables run
/// from it: lets go of it and, if no other process holds it, removes the other versions of the
/// files this process used and the rustc sessions its compiles replaced. The bytes freed.
///
/// While the process still needs the target the hold stays as it is: letting go and taking it
/// again would leave a moment in which another process could clean away what it built.
fn let_go(target_dir: &Path, held: &mut Held) -> u64 {
    if held.active > 0 || held.runs > 0 {
        return 0;
    }
    let sessions = held.sessions.take();
    // Our own hold would make us look busy to ourselves.
    held.lock = None;
    let Some(alone) = FileLock::try_acquire_exclusive(&target_dir.join(RUN_LOCK))
        .ok()
        .flatten()
    else {
        return 0;
    };
    let freed = prune_alone(target_dir, sessions);
    drop(alone);
    freed
}

/// Cleans `target_dir` while this process holds it alone.
fn prune_alone(target_dir: &Path, sessions: Option<(PathBuf, sessions::Snapshot)>) -> u64 {
    let Ok(root) = fs::canonicalize(target_dir) else {
        return 0;
    };
    let target_abs = std::path::absolute(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    let used: Vec<(PathBuf, BTreeSet<String>)> = PLACED
        .lock()
        .unwrap()
        .iter()
        .filter(|(dir, _)| dir.starts_with(&target_abs))
        .map(|(dir, names)| (dir.clone(), names.clone()))
        .collect();
    let mut freed = 0;
    for (dir, names) in &used {
        if let Some(dir) = inside(&root, dir) {
            freed += prune_dir(&dir, names);
        }
    }
    if let Some((sessions_root, before)) = sessions {
        if let Some(sessions_root) = inside(&root, &sessions_root) {
            freed += sessions::prune(&sessions_root, &before);
        }
    }
    freed
}

/// Where `dir` really is, when that is inside the target `root` (resolved): a `deps` linked
/// into another target is that target's, cleaned under its own lock.
fn inside(root: &Path, dir: &Path) -> Option<PathBuf> {
    fs::canonicalize(dir)
        .ok()
        .filter(|real| real.starts_with(root))
}

/// What Cargo built in this profile directory (`.fingerprint/<name>-<key>`): its keys, and
/// the names it built, whose object files carry no key to tell them from ours.
fn cargo_built(dir: &Path) -> (HashSet<String>, HashSet<String>) {
    let fingerprints = dir.parent().map(|p| p.join(".fingerprint"));
    let (mut keys, mut objects) = (HashSet::new(), HashSet::new());
    for e in fingerprints
        .and_then(|f| fs::read_dir(f).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(stem) = versioned_stem(&name) {
            keys.insert(key(stem).to_string());
            objects.insert(format!("{}.rcgu", head(stem).replace('-', "_")));
        }
    }
    (keys, objects)
}

/// Removes from `dir` every version of the files in `used` other than those. The bytes freed.
fn prune_dir(dir: &Path, used: &BTreeSet<String>) -> u64 {
    let keep: HashSet<(String, String)> = used.iter().filter_map(|n| version_of(n)).collect();
    let heads: HashSet<&str> = keep.iter().map(|(head, _)| head.as_str()).collect();
    if heads.is_empty() {
        return 0;
    }
    let (cargo_keys, cargo_objects) = cargo_built(dir);
    let mut freed = 0;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(version) = version_of(&name) else {
            continue;
        };
        let head = &version.0;
        if keep.contains(&version)
            || !heads.contains(head.as_str())
            || versioned_stem(&name).is_some_and(|stem| cargo_keys.contains(key(stem)))
            || cargo_objects.contains(head)
            // rustc writes an object as a file: a directory with such a name is not ours.
            || (head.ends_with(".rcgu") && !entry.file_type().is_ok_and(|t| t.is_file()))
        {
            continue;
        }
        freed += remove(&entry.path());
    }
    freed
}

/// Removes a file or a directory; the bytes it held, 0 when it could not be removed.
pub(crate) fn remove(path: &Path) -> u64 {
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

/// A target file may be a hard link to a read-only store object: only this name goes.
fn remove_file(path: &Path) -> bool {
    crate::core::unlink::removed(path)
}

/// The bytes under `path` (a file, or a directory and everything in it).
pub(crate) fn size_of(path: &Path) -> u64 {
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

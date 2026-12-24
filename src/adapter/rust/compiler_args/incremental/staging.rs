/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The staging directories that are the same on every build of a unit, and the locks a process
//! holds on them and on the unit's session.

use super::{session_dir, session_unit, stale, unit_applies};
use crate::adapter::rust::types::{BuildMode, PlannedCompilationUnit};
use crate::core::hash::Sha256;
use crate::core::lock::FileLock;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A staging directory that is the same on every build of this unit in this checkout, held by
/// this process together with the unit's session ([`held_session`]).
///
/// rustc drops an incremental session whose tracked command-line options changed, and
/// the staging path is one of them (`--remap-path-prefix <staging>=/mitts/out/<crate>`).
/// A fresh random staging directory per build therefore made every session useless. The
/// directory is emptied before use and guarded by an exclusive lock; a concurrent build
/// of the same unit gets `None` and falls back to a private directory, without a session
/// (correct, just not incremental that time). The locks stay registered until
/// [`release_stable_staging`] (usually through a [`StableStageRelease`] guard) once the
/// unit is done with them.
pub(crate) fn stable_staging_dir(
    cas_root: &Path,
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    release: bool,
    mode: BuildMode,
) -> Option<PathBuf> {
    let session = lock_session(target_dir, unit, release, mode)?;
    let (dir, stage) =
        acquire_stable_staging(cas_root, target_dir, unit, clean_crate, release, mode)?;
    let held = Held {
        session: Some(session),
        _stage: stage,
    };
    HELD_STAGES.lock().unwrap().insert(dir.clone(), held);
    Some(dir)
}

/// A staging directory of a unit whose objects stay in it, with the unit's session when it is
/// incremental: the first free one of those for `dir` (`debug_map::objects`).
///
/// A compile whose objects have the names of the last ones goes into the next directory, so the
/// last program keeps its objects if this one fails. An incremental one does not: its session is
/// only good in the same place.
pub(crate) fn lasting_staging_dir(
    dir: &Path,
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    is_script: bool,
    release: bool,
    mode: BuildMode,
) -> Option<PathBuf> {
    use crate::adapter::rust::debug_map::objects;
    let is_incremental = unit_applies(unit, release, mode);
    let take = |dir: &PathBuf, may_lose: bool| {
        objects::make_root(dir).ok()?;
        let stage = FileLock::try_acquire_exclusive(&dir.with_extension("lock")).ok()??;
        if !may_lose && objects::has_objects_to_lose(dir) {
            return None;
        }
        objects::begin(dir, is_script).ok()?;
        Some((dir.clone(), stage))
    };
    let places = objects::places(dir);
    let may_lose = is_incremental || is_script;
    let taken = places.iter().find_map(|dir| take(dir, may_lose));
    let taken = taken.or_else(|| places.iter().find_map(|dir| take(dir, true)));
    let (dir, stage) = taken?;
    let session = is_incremental
        .then(|| lock_session(target_dir, unit, release, mode))
        .flatten();
    let held = Held {
        session,
        _stage: stage,
    };
    HELD_STAGES.lock().unwrap().insert(dir.clone(), held);
    Some(dir)
}

fn lock_session(
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    release: bool,
    mode: BuildMode,
) -> Option<(PathBuf, FileLock)> {
    let session = session_dir(target_dir, unit, release, mode);
    stale::prune_once(session.parent()?);
    let lock = FileLock::try_acquire_exclusive(&session.with_extension("lock")).ok()??;
    Some((session, lock))
}

struct Held {
    session: Option<(PathBuf, FileLock)>,
    _stage: FileLock,
}

static HELD_STAGES: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

/// `-C incremental` directory for a compile in `staging`: the unit's session, when this
/// process holds it.
///
/// Two compilers of one crate never share it. rustc reads the last session in place and, at
/// the end, removes the older ones: the other compiler then lost files it had yet to copy
/// ("unable to copy ... No such file or directory", issue 394). The session has a lock of its
/// own because the staging directory lies in the store, which `--no-cache` and a compiler
/// wrapper make private to a process.
pub(crate) fn held_session(staging: &Path) -> Option<PathBuf> {
    let held = HELD_STAGES.lock().unwrap();
    let (session, _) = held.get(staging)?.session.as_ref()?;
    Some(session.clone())
}

/// rustc tracks the paths of linked rlibs when validating binary codegen units.
/// Hold a read-only name for each local dependency inside this invocation's
/// locked staging directory. Never update the shared artifact name in place.
pub(in crate::adapter::rust::compiler_args) fn stable_rlib(
    stage: &Path,
    source: &Path,
    slot: usize,
) -> Option<PathBuf> {
    // Both names must live in the same target-local store. A different
    // checkout can also have a directory named .mitts-store.
    let cas = stage.parent()?.parent()?;
    if !cfg!(target_os = "linux")
        || source.extension()? != "rlib"
        || !cas.ends_with(Path::new(crate::adapter::rust::member_store::DIR).join("cas"))
        || source.parent()? != cas.join("artifacts")
        || !HELD_STAGES.lock().unwrap().contains_key(stage)
    {
        return None;
    }
    let meta = std::fs::symlink_metadata(source).ok()?;
    if !meta.is_file() || !meta.permissions().readonly() {
        return None;
    }
    let dir = stage.join("mitts-extern");
    std::fs::create_dir_all(&dir).ok()?;
    let alias = dir.join(format!("libdep{slot}.rlib"));
    // A failed cleanup, concurrent invocation, or unsupported filesystem
    // must fall back to the exact source rather than reuse an old alias.
    std::fs::hard_link(source, &alias).ok()?;
    Some(alias)
}

/// Releases the lock of a stable staging directory; a no-op for any other path.
pub(crate) fn release_stable_staging(dir: &Path) {
    HELD_STAGES.lock().unwrap().remove(dir);
}

/// Releases a unit's stable staging directory when the unit is done.
pub(crate) struct StableStageRelease(pub PathBuf);

impl Drop for StableStageRelease {
    fn drop(&mut self) {
        release_stable_staging(&self.0);
    }
}

/// What tells the staging directory of `unit` from every other.
///
/// It is one for `check` and `clippy` of a unit both compile with rustc: they share its session.
/// Another mode has another, so that `check` and `test` can run side by side.
pub(crate) fn staging_id(
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    release: bool,
    mode: BuildMode,
) -> String {
    let mut identity = format!(
        "{}\n{}\n{}\nrelease={release}\nmode={:?}",
        target_dir.display(),
        session_unit(unit),
        unit.src_path.display(),
        unit.effective_mode(mode),
    );
    // A bitcode-only build of the unit is a different output; it must not share the
    // staging directory with the object-code build (`lto_plan`).
    if unit.lto_bitcode_only {
        identity.push_str("\nlto-bitcode-only");
    }
    Sha256::digest(identity.as_bytes())[..16].to_string()
}

fn acquire_stable_staging(
    cas_root: &Path,
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    release: bool,
    mode: BuildMode,
) -> Option<(PathBuf, FileLock)> {
    let tmp_root = crate::core::cache_namespace::compiler_tmp(cas_root);
    std::fs::create_dir_all(&tmp_root).ok()?;
    let id = staging_id(target_dir, unit, release, mode);
    let dir = tmp_root.join(format!("stage-incr_{clean_crate}_{id}"));
    let lock = FileLock::try_acquire_exclusive(&dir.with_extension("lock")).ok()??;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).ok()?;
    Some((dir, lock))
}

/// A stable view of the unit's build-script `OUT_DIR` for an incremental compile.
///
/// A workspace build script reruns after an edit, and each run's `OUT_DIR` lands in a new
/// cache directory. rustc sees that path in `--remap-path-prefix` (tracked) and would drop
/// the session again, so the incremental compile reads a hard-linked copy at
/// `<stable staging>/out` instead. Paths there are remapped to the same `/mitts/out/<crate>`
/// and dep-info under `<staging>/out` is normalised like `OUT_DIR`, so artifacts and keys
/// do not change. `None` (use `out_dir` as is) unless `staging` is a stable directory.
pub(crate) fn stable_out_dir(staging: &Path, out_dir: &Path) -> Option<PathBuf> {
    if !HELD_STAGES.lock().unwrap().contains_key(staging) || out_dir.starts_with(staging) {
        return None;
    }
    let view = staging.join("out");
    let _ = std::fs::remove_dir_all(&view);
    link_tree(out_dir, &view).ok()?;
    Some(view)
}

fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            link_tree(&src, &dst)?;
        } else if kind.is_symlink() {
            crate::core::reflink::copy_link(&src, &dst).map_err(std::io::Error::other)?;
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

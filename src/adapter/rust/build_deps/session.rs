/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependency directory of one build: made for it, or the one that stays.

use crate::adapter::rust::types::RustBuildOptions;
use crate::core::lock::FileLock;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

const DEPS_PREFIX: &str = "deps-";

static HELD_DEPS_LOCKS: Mutex<Vec<FileLock>> = Mutex::new(Vec::new());

/// The dependency directory of one build.
pub(crate) struct SessionDir(PathBuf);

impl SessionDir {
    /// The one that stays in the target directory where there is one ([`super::lasting`]), else a new
    /// one ([`create_session_dir`]). None for a build that does not run the compiler itself.
    pub(crate) fn open(
        opt: &RustBuildOptions,
        cas_root: &Path,
        target_dir: &Path,
        profile: &str,
    ) -> Result<Option<Self>> {
        if !opt.native {
            return Ok(None);
        }
        let lasting = (cfg!(target_os = "macos") && !opt.no_cache)
            .then(|| super::lasting::open(target_dir, profile, cas_root))
            .flatten();
        let dir = match lasting {
            Some(dir) => dir,
            None => create_session_dir(cas_root, opt.no_cache)?,
        };
        Ok(Some(Self(dir)))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Whether a build before this one left its files here.
    pub(crate) fn is_filled(&self) -> bool {
        super::lasting::is_filled(&self.0)
    }
}

impl Drop for SessionDir {
    fn drop(&mut self) {
        super::lasting::close(&self.0);
    }
}

/// Creates a hermetic dependency staging directory for this DAG execution inside `cas_root`.
/// For `--no-cache` (`is_ephemeral_cas`), `cas_root` is already a process-locked private store, so
/// a subdirectory inside `cas_root` avoids creating extra top-level `cas-ephemeral-*` entries.
/// For cached builds, the directory lives under `<cas_root>/tmp/deps-...` locked until process exit
/// (so post-build doctests can still read `BuildPlan.artifacts`) and swept once the process exits.
fn create_session_dir(cas_root: &Path, is_ephemeral_cas: bool) -> Result<PathBuf> {
    let seq = super::TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    if is_ephemeral_cas {
        let dir = cas_root.join(format!("{DEPS_PREFIX}{seq}"));
        fs::create_dir_all(&dir)
            .with_context(|| format!("Failed to create build-deps dir {}", dir.display()))?;
        return Ok(dir);
    }
    let tmp_root = cas_root.join("tmp");
    // Beside the build: the last one left a file for each dependency. What is not removed when
    // this process ends is left for the next one.
    let swept = tmp_root.clone();
    std::thread::spawn(move || sweep_dead_in(&swept));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let (dir, lock) = crate::core::owned_dir::create_locked(
        &tmp_root,
        &format!("{DEPS_PREFIX}{pid}-{seq}-{nanos:x}"),
    )
    .context("Failed to create the build-deps dir")?;
    HELD_DEPS_LOCKS.lock().unwrap().push(lock);
    Ok(dir)
}

/// Removes `deps-*` directories in `tmp_root` whose owner process has exited. One without the
/// owner's lock file was not made by [`create_session_dir`].
pub(crate) fn sweep_dead_in(tmp_root: &Path) {
    let Ok(entries) = fs::read_dir(tmp_root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(DEPS_PREFIX) {
            continue;
        }
        let owner = entry.path().join(crate::core::owned_dir::OWNER_LOCK);
        // Not what a link leads to.
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && fs::symlink_metadata(owner).is_ok_and(|meta| meta.is_file())
        {
            crate::core::owned_dir::remove_owned(&entry.path());
        }
    }
    crate::core::owned_dir::sweep_abandoned_staging(tmp_root, DEPS_PREFIX);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The directory a link leads to is not a build's, whatever the link is called.
    #[test]
    fn only_directories_of_ended_builds_are_removed() {
        let temp = tempfile::tempdir().unwrap();
        let (root, other) = (temp.path().join("tmp"), temp.path().join("other"));
        fs::create_dir_all(&root).unwrap();
        let (ended, lock) = crate::core::owned_dir::create_locked(&root, "deps-1").unwrap();
        fs::write(ended.join("libx.rmeta"), "").unwrap();
        drop(lock);
        let notes = root.join("deps-notes");
        for dir in [&other, &notes] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("keep"), "").unwrap();
        }
        std::os::unix::fs::symlink(&other, root.join("deps-2")).unwrap();
        sweep_dead_in(&root);
        assert!(!ended.exists());
        for dir in [&other, &notes] {
            assert!(dir.join("keep").is_file());
            assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        }
    }
}

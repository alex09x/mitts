/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::rust::dag_unit::ExecutionContext;
use crate::core::cas::ContentAddressedStore;
use crate::core::target_index::TargetArtifactIndex;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The files already in the target directory, so that a build that changes nothing leaves them:
/// debug info, and on macOS the libraries of the dependencies.
pub(crate) struct Placed<'a> {
    index: Option<&'a Arc<Mutex<TargetArtifactIndex>>>,
    target_dir: &'a Path,
}

impl<'a> Placed<'a> {
    /// The build's target directory and its record of what is there.
    pub(crate) fn of(ctx: &'a ExecutionContext<'_>) -> Self {
        Self {
            index: ctx.target_index,
            target_dir: ctx.target_dir,
        }
    }

    pub(crate) fn put(&self, cas: &ContentAddressedStore, hash: &str, dest: &Path) -> Result<()> {
        let key = dest.strip_prefix(self.target_dir).ok();
        let key = key.map(|rel| rel.to_string_lossy().into_owned());
        let known = self.index.zip(key);
        if let Some((index, key)) = known.as_ref().filter(|_| !cas.verifies_restores()) {
            // The files are looked at without the lock: other units place theirs meanwhile.
            let record = index.lock().unwrap().artifacts.get(key).cloned();
            if TargetArtifactIndex::matches(record.as_ref(), cas, hash, dest) {
                return Ok(());
            }
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        // Elsewhere the new file takes the place of the old one in one step.
        if cfg!(windows) {
            let _ = fs::remove_file(dest);
        }
        cas.restore_object(hash, dest, false)
            .with_context(|| format!("placing {}", dest.display()))?;
        if let Some((index, key)) = known {
            index.lock().unwrap().record(key, hash.to_string(), dest);
        }
        Ok(())
    }
}

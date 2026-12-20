// Mitts Build — named compiler artifacts in a content store..
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::ContentAddressedStore;
use crate::core::reflink::reflink_or_copy;
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::PathBuf;

impl ContentAddressedStore {
    /// Returns the path to a named artifact in `{cas_root}/artifacts/lib{crate_name}-{hash}.{ext}`.
    /// If the file does not yet exist in `{cas_root}/artifacts/`, links or copies it from `{objects_dir}/{hash}`.
    /// This allows `rustc --extern` to consume artifacts directly from the Global CAS with valid `lib*.rlib` naming.
    pub fn named_artifact_path(&self, crate_name: &str, hash: &str, ext: &str) -> Result<PathBuf> {
        self.named_artifact_path_with_disambiguator(crate_name, hash, hash, ext)
    }

    /// Returns the path to a named artifact in `{cas_root}/artifacts/lib{crate_name}-{disambiguator}.{ext}`
    /// (or `{cas_root}/artifacts-meta/` for metadata-only `-m` disambiguators).
    pub fn named_artifact_path_with_disambiguator(
        &self,
        crate_name: &str,
        content_hash: &str,
        disambiguator: &str,
        ext: &str,
    ) -> Result<PathBuf> {
        let (artifacts_dir, short_hash) = if let Some(base) = disambiguator.strip_suffix("-m") {
            (
                self.root.join("artifacts-meta"),
                &base[..base.len().min(16)],
            )
        } else {
            (
                self.root.join("artifacts"),
                &disambiguator[..disambiguator.len().min(16)],
            )
        };
        let clean_crate = crate_name.replace('-', "_");
        let artifact_name = format!("lib{}-{}.{}", clean_crate, short_hash, ext);
        let artifact_path = artifacts_dir.join(&artifact_name);
        let obj_path = self.object_path(content_hash);
        let obj_meta = fs::metadata(&obj_path)
            .with_context(|| format!("CAS object not found: {}", content_hash))?;
        if !obj_meta.is_file() {
            bail!("CAS object not found: {}", content_hash);
        }
        // The alias shares the object's inode: it is only as trustworthy as the object.
        self.ensure_trusted_object(content_hash, &obj_path)?;

        let sidecar_path = artifacts_dir.join(format!(".{}.cas_hash", artifact_name));

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = fs::metadata(&artifact_path) {
                if meta.ino() == obj_meta.ino() && meta.dev() == obj_meta.dev() {
                    return Ok(artifact_path);
                }
                if meta.len() == obj_meta.len()
                    && fs::read_to_string(&sidecar_path)
                        .map(|s| s.trim() == content_hash)
                        .unwrap_or(false)
                {
                    return Ok(artifact_path);
                }
            }
        }

        // Windows: a hard link is recognized by its file index, as an inode is on Unix. Without
        // that, a hard-linked alias (which has no sidecar) was replaced on every lookup, and a
        // rename over an `.rlib` another rustc had open left the name pending deletion: the
        // next rustc could not open it (E0463 "can't find crate"), for bat, starship, bottom
        // and alacritty build scripts.
        #[cfg(not(unix))]
        let alias_is_current = || {
            fs::metadata(&artifact_path).is_ok_and(|meta| {
                crate::core::file_id::same_file(&artifact_path, &obj_path)
                    || (meta.len() == obj_meta.len()
                        && fs::read_to_string(&sidecar_path)
                            .map(|s| s.trim() == content_hash)
                            .unwrap_or(false))
            })
        };
        #[cfg(not(unix))]
        if alias_is_current() {
            return Ok(artifact_path);
        }

        // A cache hit is read-only. Create directories only when publishing or
        // repairing an alias, avoiding mkdir contention between cached readers.
        fs::create_dir_all(&artifacts_dir)?;
        let pid = std::process::id();
        let tid = format!("{:?}", std::thread::current().id());
        let clean_tid: String = tid.chars().filter(|c| c.is_alphanumeric()).collect();
        let tmp_name = format!(".tmp_{}_{}_{}.{}", clean_crate, pid, clean_tid, ext);
        let tmp_path = artifacts_dir.join(tmp_name);

        let _ = fs::remove_file(&tmp_path);
        let hardlinked = fs::hard_link(&obj_path, &tmp_path).is_ok();
        if !hardlinked {
            reflink_or_copy(&obj_path, &tmp_path, false)?;
        }
        // A concurrent publisher may have placed it meanwhile; never rename over a current
        // alias on Windows, where another rustc may be reading it.
        #[cfg(not(unix))]
        if alias_is_current() {
            let _ = fs::remove_file(&tmp_path);
            return Ok(artifact_path);
        }
        let _ = fs::rename(&tmp_path, &artifact_path);
        let _ = fs::remove_file(&tmp_path);
        if hardlinked {
            let _ = fs::remove_file(&sidecar_path);
        } else {
            let _ = fs::write(&sidecar_path, content_hash);
        }

        Ok(artifact_path)
    }
}

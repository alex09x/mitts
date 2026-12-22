/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Storing a freshly built file by moving it into the store instead of copying it.
//!
//! [`ContentAddressedStore::store_file`] copies its source, which stays where it is. For a
//! file that is about to be placed in `target/` anyway, such as a linked executable, that
//! leaves two full copies on a filesystem without reflinks: the one in `target/` and the
//! store object (issue 323). [`ContentAddressedStore::adopt_file`] renames the file into
//! the store instead; the caller then places it the way a cache hit does
//! ([`ContentAddressedStore::restore_object`]: a reflink, else a read-only link to the
//! object, else a copy), so a fresh build and a hit leave the same file behind.

use super::{ContentAddressedStore, TMP_COUNTER};
use crate::core::hash::Sha256;
use crate::core::reflink::reflink_or_copy;
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

/// The result of [`ContentAddressedStore::adopt_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub hash: String,
    pub size: u64,
    /// The source was renamed into the store and no longer exists. Otherwise it is left
    /// where it was: the store already had the object, or the store is on another
    /// filesystem and got a copy.
    pub moved: bool,
}

impl ContentAddressedStore {
    /// Stores `source` like [`Self::store_inspecting`], moving it into the store when the
    /// store is on the same filesystem. `inspect` sees exactly the hashed bytes. The source
    /// must be private to the caller (a staging file): it is sealed read-only and renamed.
    pub(crate) fn adopt_file(&self, source: &Path, inspect: impl FnMut(&[u8])) -> Result<Adopted> {
        let file = fs::File::open(source)
            .with_context(|| format!("Failed to open artifact {}", source.display()))?;
        let hash = Sha256::digest_inspecting(file, inspect)
            .with_context(|| format!("Failed to compute SHA-256 for {}", source.display()))?;
        self.note_stored(&hash);
        let size = fs::metadata(source)
            .with_context(|| format!("Failed to read metadata for {}", source.display()))?
            .len();
        let dest = self.object_path(&hash);
        if dest.is_file() {
            if self.verify_object(&hash).unwrap_or(false) {
                return Ok(Adopted {
                    hash,
                    size,
                    moved: false,
                });
            }
            let _ = fs::remove_file(&dest);
        }

        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .tmp_dir
            .join(format!("{hash}.{}.{counter}.tmp", std::process::id()));
        let _ = fs::create_dir_all(&self.tmp_dir);
        super::super::cache_layout::prepare(&dest)?;
        // A rename keeps the inode: nothing is copied. Across filesystems it fails and the
        // bytes are copied as `store_file` does, leaving the source in place.
        let moved = fs::rename(source, &tmp).is_ok();
        if !moved {
            reflink_or_copy(source, &tmp, false)
                .with_context(|| format!("Failed to stage file to {}", tmp.display()))?;
        }
        // No second read: the rename keeps the inode that was hashed, and nothing else
        // writes a staging file (the copy path trusts its source the same way).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444));
        }
        if let Err(error) = fs::rename(&tmp, &dest) {
            if !self.verify_object(&hash).unwrap_or(false) {
                if moved {
                    let _ = fs::rename(&tmp, source);
                } else {
                    let _ = fs::remove_file(&tmp);
                }
                bail!("Failed to publish CAS object {}: {error}", dest.display());
            }
            // Published by another process meanwhile: the same bytes.
            let _ = fs::remove_file(&tmp);
        }
        Ok(Adopted { hash, size, moved })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_fresh_file_moves_into_the_store_and_keeps_its_inode() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas")).unwrap();
        let source = dir.path().join("bin");
        fs::write(&source, b"executable bytes").unwrap();
        let inode = fs::metadata(&source).unwrap().ino();
        let mut seen = Vec::new();
        let adopted = cas
            .adopt_file(&source, |c| seen.extend_from_slice(c))
            .unwrap();
        assert!(adopted.moved);
        assert!(!source.exists());
        assert_eq!(seen, b"executable bytes");
        let object = cas.object_path(&adopted.hash);
        assert_eq!(fs::metadata(&object).unwrap().ino(), inode);
        assert_eq!(fs::read(&object).unwrap(), b"executable bytes");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&object).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(adopted.size, 16);
    }

    #[test]
    fn an_object_the_store_has_leaves_the_source_alone() {
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas")).unwrap();
        let first = dir.path().join("first");
        fs::write(&first, b"same").unwrap();
        let (hash, _) = cas.store_file(&first).unwrap();
        let second = dir.path().join("b");
        fs::write(&second, b"same").unwrap();
        let adopted = cas.adopt_file(&second, |_| {}).unwrap();
        assert_eq!(adopted.hash, hash);
        assert!(!adopted.moved);
        assert_eq!(fs::read(&second).unwrap(), b"same");
    }

    #[test]
    fn a_damaged_object_is_replaced_by_the_fresh_file() {
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas")).unwrap();
        let source = dir.path().join("bin");
        fs::write(&source, b"good").unwrap();
        let hash = Sha256::digest(b"good");
        let object = cas.object_path(&hash);
        super::super::super::cache_layout::prepare(&object).unwrap();
        fs::write(&object, b"bad!").unwrap();
        let adopted = cas.adopt_file(&source, |_| {}).unwrap();
        assert!(adopted.moved);
        assert_eq!(fs::read(cas.object_path(&hash)).unwrap(), b"good");
    }
}

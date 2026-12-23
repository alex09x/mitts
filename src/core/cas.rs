/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::core::hash::Sha256;
use crate::core::reflink::{reflink_or_copy, StoreHardlinks};
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[path = "cas_adopt.rs"]
mod adopt;
mod names;
pub use adopt::Adopted;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Content-Addressed Store (CAS) managing immutable build artifacts.
#[derive(Debug, Clone)]
pub struct ContentAddressedStore {
    root: PathBuf,
    objects_dir: PathBuf,
    tmp_dir: PathBuf,
    /// Re-hash every object before restoring it. Objects are published atomically
    /// (staged, then renamed) and stored read-only, so the default trusts them; the
    /// full check costs one read of every restored byte and is enabled with
    /// `MITTS_VERIFY_RESTORE=1` or [`Self::with_restore_verification`].
    verify_on_restore: bool,
    /// How an object reaches the workspace: reflink where the filesystem can, otherwise
    /// a read-only hardlink to the immutable object (the default, `auto`), so filesystems
    /// without reflink stop copying every artifact byte. `MITTS_STORE_HARDLINKS=0` keeps
    /// the copy-only policy, `=1` prefers links everywhere. A link never carries write
    /// bits; the intra-workspace e2e test pins that.
    store_hardlinks: StoreHardlinks,
    /// Objects this process stored; see [`Self::stored`].
    stored: Arc<Mutex<HashSet<String>>>,
}

/// Environment variable that turns full integrity hashing on every restore back on.
pub const VERIFY_RESTORE_VAR: &str = "MITTS_VERIFY_RESTORE";
/// Environment variable selecting the store-hardlink policy: `0` never, `1` always,
/// unset or `auto` only where reflink is unavailable.
pub const STORE_HARDLINKS_VAR: &str = "MITTS_STORE_HARDLINKS";

fn store_hardlinks_from_env() -> StoreHardlinks {
    match std::env::var(STORE_HARDLINKS_VAR).as_deref().map(str::trim) {
        Ok("0") | Ok("false") | Ok("no") | Ok("never") => StoreHardlinks::Never,
        Ok("1") | Ok("true") | Ok("yes") | Ok("always") => StoreHardlinks::Always,
        _ => StoreHardlinks::Fallback,
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

impl ContentAddressedStore {
    /// Initializes or opens a CAS at the specified directory.
    pub fn new(root: PathBuf) -> Result<Self> {
        Self::open(root, false)
    }

    pub(crate) fn scoped(root: PathBuf) -> Result<Self> {
        Self::open(root, true)
    }

    pub fn objects_dir(&self) -> &Path {
        &self.objects_dir
    }

    pub(crate) fn cache_root(&self) -> &Path {
        super::cache_namespace::owner(&self.root)
            .or_else(|| self.root.parent())
            .unwrap_or(&self.root)
    }

    pub(crate) fn layout(root: PathBuf, scoped: bool) -> Self {
        let root = if root.is_relative() {
            std::env::current_dir()
                .map(|cwd| cwd.join(&root))
                .unwrap_or(root)
        } else {
            root
        };
        let objects_dir = if scoped {
            root.clone()
        } else {
            root.join("objects")
        };
        let tmp_dir = root.join("tmp");

        Self {
            root,
            objects_dir,
            tmp_dir,
            verify_on_restore: env_flag(VERIFY_RESTORE_VAR),
            store_hardlinks: store_hardlinks_from_env(),
            stored: Arc::default(),
        }
    }

    fn open(root: PathBuf, scoped: bool) -> Result<Self> {
        let store = Self::layout(root, scoped);
        fs::create_dir_all(&store.objects_dir).with_context(|| {
            format!(
                "Failed to create CAS objects directory: {:?}",
                store.objects_dir
            )
        })?;
        fs::create_dir_all(&store.tmp_dir)
            .with_context(|| format!("Failed to create CAS tmp directory: {:?}", store.tmp_dir))?;
        Ok(store)
    }

    /// Sets how restores link store objects into the workspace (see `store_hardlinks`).
    pub fn with_store_hardlinks(mut self, policy: StoreHardlinks) -> Self {
        self.store_hardlinks = policy;
        self
    }

    /// The store-hardlink policy restores follow.
    pub fn store_hardlinks(&self) -> StoreHardlinks {
        self.store_hardlinks
    }

    /// Whether restores re-hash the object first: a file already in place is then no reason
    /// to skip one.
    pub fn verifies_restores(&self) -> bool {
        self.verify_on_restore
    }

    /// Sets whether every restore re-hashes the object first (see `verify_on_restore`).
    pub fn with_restore_verification(mut self, enabled: bool) -> Self {
        self.verify_on_restore = enabled;
        self
    }

    /// Whether restores re-hash objects before linking them.
    pub fn verifies_on_restore(&self) -> bool {
        self.verify_on_restore
    }

    /// Resolves the default global CAS directory path (`<cache root>/cas`, see
    /// [`crate::core::cache_root`] for the precedence).
    pub fn default_path() -> PathBuf {
        crate::core::cache_root::default_root().join(crate::core::cache_root::CAS_DIR)
    }

    /// Creates a store with the default path.
    pub fn default_store() -> Result<Self> {
        Self::new(Self::default_path())
    }

    /// Returns the root directory of this CAS.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the absolute path where an object with the given SHA-256 hash would reside.
    pub fn object_path(&self, hash: &str) -> PathBuf {
        super::cache_layout::path(&self.objects_dir, hash, "")
    }

    /// Checks if an object exists in the store.
    pub fn has_object(&self, hash: &str) -> bool {
        self.object_path(hash).is_file()
    }

    /// Verifies the integrity of an object in the CAS by re-hashing its contents.
    pub fn verify_object(&self, hash: &str) -> Result<bool> {
        let path = self.object_path(hash);
        if !path.is_file() {
            return Ok(false);
        }
        let calculated = Sha256::digest_file(&path)?;
        Ok(calculated == hash)
    }

    /// The hashes this process has stored, whether or not the object was there before.
    pub fn stored(&self) -> HashSet<String> {
        self.stored.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn note_stored(&self, hash: &str) {
        if let Ok(mut stored) = self.stored.lock() {
            stored.insert(hash.to_string());
        }
    }

    /// Atomically stores a file into the CAS, marking it read-only (`0o444`).
    /// Returns the SHA-256 hash and file size in bytes.
    pub fn store_file(&self, source_path: &Path) -> Result<(String, u64)> {
        self.store_inspecting(source_path, |_| {})
    }

    /// Inspect exactly the bytes hashed for publication, including on an existing-object hit.
    pub(crate) fn store_inspecting(
        &self,
        source_path: &Path,
        inspect: impl FnMut(&[u8]),
    ) -> Result<(String, u64)> {
        let file = fs::File::open(source_path)
            .with_context(|| format!("Failed to open artifact {}", source_path.display()))?;
        let hash = Sha256::digest_inspecting(file, inspect)
            .with_context(|| format!("Failed to compute SHA-256 for {:?}", source_path))?;
        self.note_stored(&hash);
        let metadata = fs::metadata(source_path)
            .with_context(|| format!("Failed to read metadata for {:?}", source_path))?;
        let file_size = metadata.len();

        let dest_path = self.object_path(&hash);
        if dest_path.is_file() {
            if self.verify_object(&hash).unwrap_or(false) {
                return Ok((hash, file_size));
            } else {
                let _ = fs::remove_file(&dest_path);
            }
        }

        // Staging via unique temporary file
        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_file_path = self
            .tmp_dir
            .join(format!("{}.{}.{}.tmp", hash, pid, counter));

        let _ = fs::create_dir_all(&self.tmp_dir);
        super::cache_layout::prepare(&dest_path)?;

        reflink_or_copy(source_path, &tmp_file_path, false)
            .with_context(|| format!("Failed to stage file to {:?}", tmp_file_path))?;

        // Mark read-only in the immutable store
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_file_path, fs::Permissions::from_mode(0o444));
        }

        // Atomically rename to permanent content-addressed location
        if let Err(rename_err) = fs::rename(&tmp_file_path, &dest_path) {
            // If rename failed because destination already exists (from a concurrent worker), clean up tmp
            if self.verify_object(&hash).unwrap_or(false) {
                let _ = fs::remove_file(&tmp_file_path);
            } else {
                let _ = fs::remove_file(&tmp_file_path);
                bail!(
                    "Failed to atomically publish CAS object to {:?}: {}",
                    dest_path,
                    rename_err
                );
            }
        }

        Ok((hash, file_size))
    }

    /// Atomically stores raw in-memory bytes into the CAS.
    pub fn store_bytes(&self, bytes: &[u8]) -> Result<(String, u64)> {
        let hash = Sha256::digest(bytes);
        self.note_stored(&hash);
        let file_size = bytes.len() as u64;

        let dest_path = self.object_path(&hash);
        if dest_path.is_file() {
            if let Ok(dest_meta) = fs::metadata(&dest_path) {
                if dest_meta.len() == file_size && self.verify_object(&hash).unwrap_or(false) {
                    return Ok((hash, file_size));
                }
            }
        }

        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_file_path = self
            .tmp_dir
            .join(format!("{}.{}.{}.tmp", hash, pid, counter));

        super::cache_layout::prepare(&dest_path)?;
        fs::write(&tmp_file_path, bytes)
            .with_context(|| format!("Failed to write bytes to {:?}", tmp_file_path))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_file_path, fs::Permissions::from_mode(0o444));
        }

        if let Err(rename_err) = fs::rename(&tmp_file_path, &dest_path) {
            if self.verify_object(&hash).unwrap_or(false) {
                let _ = fs::remove_file(&tmp_file_path);
            } else {
                let _ = fs::remove_file(&tmp_file_path);
                bail!(
                    "Failed to atomically publish CAS object to {:?}: {}",
                    dest_path,
                    rename_err
                );
            }
        }

        Ok((hash, file_size))
    }

    /// A store object is published read-only. Write bits on it mean someone reached the
    /// shared inode through a store hardlink in a workspace (`chmod u+w`); its bytes can no
    /// longer be trusted without re-hashing, whatever the restore policy says. A mismatch
    /// removes the object; a match reseals it.
    fn ensure_trusted_object(&self, hash: &str, obj_path: &Path) -> Result<()> {
        #[cfg(unix)]
        let object_was_writable = {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(obj_path)
                .map(|m| m.permissions().mode() & 0o222 != 0)
                .unwrap_or(false)
        };
        #[cfg(not(unix))]
        let object_was_writable = false;
        if (self.verify_on_restore || object_was_writable) && !self.verify_object(hash)? {
            // Remove corrupted object so it does not poison future builds
            let _ = fs::remove_file(obj_path);
            bail!("CAS object corrupted (integrity hash mismatch): {}", hash);
        }
        #[cfg(unix)]
        if object_was_writable {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(obj_path, fs::Permissions::from_mode(0o444));
        }
        Ok(())
    }

    /// Marks an object as used now, for the least-recently-used order of `gc`: its
    /// modification time is moved forward when it is older than `gc::eviction::TOUCH_INTERVAL`
    /// (at most one metadata write an hour per object). The owner may set the times of a
    /// read-only file, so the object stays sealed. Failures are ignored: a missed touch only
    /// makes the object look older.
    pub fn touch_object(&self, hash: &str) {
        let path = self.object_path(hash);
        let now = std::time::SystemTime::now();
        let stale = fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| {
                now.duration_since(t)
                    .is_ok_and(|age| age >= crate::core::gc::eviction::TOUCH_INTERVAL)
            });
        if stale {
            let _ = crate::core::file_time::set_modified(&path, now);
        }
    }

    /// Restores an object from CAS into `dest_path` via CoW reflink or byte copy.
    /// With restore verification on, the object is re-hashed first and a corrupted one
    /// is removed instead of restored.
    pub fn restore_object(&self, hash: &str, dest_path: &Path, executable: bool) -> Result<()> {
        let obj_path = self.object_path(hash);
        if !obj_path.is_file() {
            bail!("CAS object not found: {}", hash);
        }

        self.ensure_trusted_object(hash, &obj_path)?;

        crate::core::reflink::restore_store_object(
            &obj_path,
            dest_path,
            executable,
            self.store_hardlinks,
        )
    }
}

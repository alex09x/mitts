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
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// An output artifact recorded in an action cache entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedOutput {
    /// Relative path within the build target directory (e.g. "debug/hello-rust")
    pub relative_path: PathBuf,
    /// Content hash referencing an object in the Content-Addressed Store
    pub cas_hash: String,
    /// Size of the output file in bytes
    pub file_size: u64,
    /// Whether the file is an executable binary
    pub executable: bool,
}

/// An entry in the Action Cache mapping an Action Key to its resulting artifacts and outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionCacheEntry {
    pub action_key: String,
    pub action_id: String,
    pub created_at_secs: u64,
    pub outputs: Vec<CachedOutput>,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    /// The projects whose target this is ([`target_scope`] of each manifest path): keys are
    /// path-independent, so another project with the same sources uses the same entry and
    /// adds itself on its first hit ([`ActionCache::record_scope`]). Entries with the same
    /// `action_id` and a shared scope are versions of one target, and GC prunes the older
    /// ones first; `action_id` alone (`app@0.1.0::bin:app`) also matches unrelated
    /// projects. Empty in entries written before it existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_scopes: Vec<String>,
}

/// A short, stable digest of `manifest`'s absolute path, for [`ActionCacheEntry::target_scopes`].
pub fn target_scope(manifest: &Path) -> String {
    let path = std::path::absolute(manifest).unwrap_or_else(|_| manifest.to_path_buf());
    let digest = crate::core::hash::Sha256::digest(path.to_string_lossy().as_bytes());
    digest[..16].to_string()
}

/// The Action Cache (AC) storing metadata of previously completed build actions.
#[derive(Debug, Clone)]
pub struct ActionCache {
    names: Option<super::cache_namespace::ActionNames>,
    root: PathBuf,
    tmp_dir: PathBuf,
    locks_dir: PathBuf,
    /// Keys this process found or published (shared by clones): what a build used, so a
    /// project's own store can drop the versions it no longer uses (`member_store`).
    used: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl ActionCache {
    /// Initializes or opens an Action Cache at the specified directory.
    pub fn new(root: PathBuf) -> Result<Self> {
        Self::open(root, None)
    }

    pub(crate) fn scoped(
        root: PathBuf,
        names: super::cache_namespace::ActionNames,
    ) -> Result<Self> {
        Self::open(root, Some(names))
    }

    pub(crate) fn layout(
        root: PathBuf,
        names: Option<super::cache_namespace::ActionNames>,
    ) -> Self {
        let root = if root.is_relative() {
            std::env::current_dir()
                .map(|cwd| cwd.join(&root))
                .unwrap_or(root)
        } else {
            root
        };
        let tmp_dir = root.join("tmp");
        let locks_dir = root.parent().unwrap_or(&root).join("locks");

        Self {
            names,
            root,
            tmp_dir,
            locks_dir,
            used: Arc::default(),
        }
    }

    fn open(root: PathBuf, names: Option<super::cache_namespace::ActionNames>) -> Result<Self> {
        let store = Self::layout(root, names);
        let Self {
            root,
            tmp_dir,
            locks_dir,
            ..
        } = &store;
        let manifests_dir = store.manifest_dir();
        fs::create_dir_all(root)
            .with_context(|| format!("Failed to create Action Cache directory: {:?}", root))?;
        fs::create_dir_all(tmp_dir).with_context(|| {
            format!("Failed to create Action Cache tmp directory: {:?}", tmp_dir)
        })?;
        fs::create_dir_all(locks_dir)
            .with_context(|| format!("Failed to create locks directory: {:?}", locks_dir))?;
        fs::create_dir_all(&manifests_dir).with_context(|| {
            format!("Failed to create manifests directory: {:?}", manifests_dir)
        })?;

        Ok(store)
    }

    /// Resolves the default global Action Cache directory path (`<cache root>/ac`, see
    /// [`crate::core::cache_root`] for the precedence).
    pub fn default_path() -> PathBuf {
        crate::core::cache_root::default_root().join(crate::core::cache_root::ACTION_CACHE_DIR)
    }

    /// Creates an Action Cache with default path.
    pub fn default_cache() -> Result<Self> {
        Self::new(Self::default_path())
    }

    /// Returns the root directory of this Action Cache.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The keys this process found ([`Self::get`]) or published ([`Self::put`]).
    pub fn used_keys(&self) -> std::collections::HashSet<String> {
        self.used.lock().map(|u| u.clone()).unwrap_or_default()
    }

    fn mark_used(&self, key: &str) {
        if let Ok(mut used) = self.used.lock() {
            used.insert(key.to_string());
        }
    }

    /// Returns the directory used for single-flight action locks.
    pub fn locks_dir(&self) -> &Path {
        &self.locks_dir
    }

    /// Returns the path to the lock file for a specific action key.
    pub fn lock_path(&self, action_key: &str) -> PathBuf {
        let name = self.id(action_key);
        super::cache_layout::path(&self.locks_dir, &name, ".lock")
    }

    /// Returns the entry file path for a given action key.
    pub fn entry_path(&self, action_key: &str) -> PathBuf {
        self.path_by_id(&self.id(action_key))
    }

    fn id(&self, key: &str) -> String {
        use super::cache_namespace::ActionNames;
        match self.names {
            None => safe_key_file_name(key),
            Some(ActionNames::Digest) if super::cache_layout::levels(key).is_some() => key.into(),
            Some(_) => Sha256::digest(key.as_bytes()),
        }
    }

    fn path_by_id(&self, id: &str) -> PathBuf {
        let ext = if self.names.is_some() { "" } else { ".json" };
        super::cache_layout::path(&self.root, id, ext)
    }

    pub(crate) fn file_id<'a>(&self, path: &'a Path) -> Option<&'a str> {
        let name = path.file_name()?.to_str()?;
        if self.names.is_some() {
            super::cache_layout::levels(name).map(|_| name)
        } else {
            name.strip_suffix(".json")
        }
    }

    pub(crate) fn read_id(&self, id: &str) -> Option<ActionCacheEntry> {
        serde_json::from_slice(&fs::read(self.path_by_id(id)).ok()?).ok()
    }

    /// Retrieves an entry from the Action Cache if present.
    pub fn get(&self, action_key: &str) -> Result<Option<ActionCacheEntry>> {
        let path = self.entry_path(action_key);
        if !path.is_file() {
            return Ok(None);
        }

        let content = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read AC entry from {:?}", path))?;
        let entry: ActionCacheEntry = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse AC entry from {:?}", path))?;
        self.mark_used(action_key);
        Ok(Some(entry))
    }

    /// Returns the directory for action manifests.
    pub fn manifest_dir(&self) -> PathBuf {
        self.root.join("manifests")
    }

    /// Returns the path to the manifest file for a given base action key.
    pub fn manifest_path(&self, base_key: &str) -> PathBuf {
        let name = safe_key_file_name(base_key);
        super::cache_layout::path(&self.manifest_dir(), &name, ".json")
    }

    /// Returns the path to the lock file for updating an action manifest.
    pub fn manifest_lock_path(&self, base_key: &str) -> PathBuf {
        let name = safe_key_file_name(base_key);
        super::cache_layout::path(&self.locks_dir, &name, ".manifest.lock")
    }

    /// Retrieves an ActionManifest for a given base key if present.
    pub fn get_manifest(
        &self,
        base_key: &str,
    ) -> Result<Option<super::action_manifest::ActionManifest>> {
        super::action_manifest::ActionManifest::from_file(&self.manifest_path(base_key))
    }

    /// Records or updates an entry in the ActionManifest for a base key.
    pub fn record_manifest_entry(
        &self,
        base_key: &str,
        extra_inputs: Vec<(String, String)>,
        result_key: &str,
    ) -> Result<()> {
        let lock_path = self.manifest_lock_path(base_key);
        let _lock = crate::core::lock::FileLock::acquire_exclusive(&lock_path)?;

        let mut manifest = self.get_manifest(base_key)?.unwrap_or_else(|| {
            super::action_manifest::ActionManifest {
                base_key: base_key.to_string(),
                entries: Vec::new(),
            }
        });

        manifest.record_entry(extra_inputs, result_key.to_string());
        let path = self.manifest_path(base_key);
        super::cache_layout::prepare(&path)?;
        manifest.save_atomic(&path, &self.tmp_dir)
    }

    /// Adds `scope` to the projects of a hit entry, once per project: the entry file is
    /// rewritten only when the scope is new. Two projects adding themselves at the same
    /// moment may lose one of the two; that project's next hit adds it again, and until
    /// then GC may only prune the version early (a rebuild, never a wrong output).
    pub fn record_scope(&self, entry: &ActionCacheEntry, scope: String) {
        if entry.target_scopes.is_empty() || entry.target_scopes.contains(&scope) {
            return;
        }
        let mut updated = entry.clone();
        updated.target_scopes.push(scope);
        let _ = self.put(&updated);
    }

    /// Atomically publishes an entry into the Action Cache.
    pub fn put(&self, entry: &ActionCacheEntry) -> Result<()> {
        let json_bytes = serde_json::to_vec_pretty(entry)
            .context("Failed to serialize ActionCacheEntry to JSON")?;

        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let safe_key = safe_key_file_name(&entry.action_key);
        let tmp_path = self
            .tmp_dir
            .join(format!("{}.{}.{}.tmp", safe_key, pid, counter));

        let dest_path = self.entry_path(&entry.action_key);
        super::cache_layout::prepare(&dest_path)?;
        fs::write(&tmp_path, json_bytes)
            .with_context(|| format!("Failed to write AC tmp entry to {:?}", tmp_path))?;

        if let Err(err) = fs::rename(&tmp_path, &dest_path) {
            let _ = fs::remove_file(&tmp_path);
            bail!(
                "Failed to atomically publish AC entry to {:?}: {}",
                dest_path,
                err
            );
        }
        self.mark_used(&entry.action_key);
        Ok(())
    }

    /// Deterministically derives a 64-character SHA-256 Action Key from input parameters.
    pub fn derive_action_key(
        toolchain_version: &str,
        target_triple: &str,
        profile: &str,
        flags: &[String],
        features: &[String],
        source_hashes: &[(&str, &str)],
        dep_hashes: &[(&str, &str)],
    ) -> String {
        // Compiler flags are order-sensitive (e.g. repeated arguments or overrides).
        // Preserve exact command-line invocation order.
        let mut sorted_features = features.to_vec();
        sorted_features.sort();

        let mut sorted_sources = source_hashes.to_vec();
        sorted_sources.sort_by_key(|(path, _)| *path);

        let mut sorted_deps = dep_hashes.to_vec();
        sorted_deps.sort_by_key(|(name, _)| *name);

        let mut payload = String::new();
        payload.push_str("action_schema: v2\n");
        payload.push_str("toolchain: ");
        payload.push_str(toolchain_version.trim());
        payload.push('\n');

        payload.push_str("target: ");
        payload.push_str(target_triple.trim());
        payload.push('\n');

        payload.push_str("profile: ");
        payload.push_str(profile.trim());
        payload.push('\n');

        payload.push_str("flags:\n");
        for f in flags {
            payload.push_str("  ");
            payload.push_str(f);
            payload.push('\n');
        }

        payload.push_str("features:\n");
        for feat in &sorted_features {
            payload.push_str("  ");
            payload.push_str(feat);
            payload.push('\n');
        }

        payload.push_str("sources:\n");
        for (path, hash) in sorted_sources {
            payload.push_str("  ");
            payload.push_str(path);
            payload.push_str(": ");
            payload.push_str(hash);
            payload.push('\n');
        }

        payload.push_str("deps:\n");
        for (name, hash) in sorted_deps {
            payload.push_str("  ");
            payload.push_str(name);
            payload.push_str(": ");
            payload.push_str(hash);
            payload.push('\n');
        }

        Sha256::digest(payload.as_bytes())
    }
}

pub fn safe_key_file_name(key: &str) -> String {
    if key.len() > 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Sha256::digest(key.as_bytes())
    } else {
        key.to_string()
    }
}

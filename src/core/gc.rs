/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub mod eviction;
pub(crate) mod sweep;
use super::cache_namespace::{self, ActionNames, Stores};
use std::path::Path;

use super::{action_cache::ActionCache, cas::ContentAddressedStore, lock::FileLock};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime},
};

/// Report generated after running garbage collection on the cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    pub objects_examined: usize,
    pub objects_pruned: usize,
    pub bytes_freed: u64,
    pub bytes_retained: u64,
    pub build_held_cache: bool,
}

/// Options configuring cache garbage collection and storage quotas.
#[derive(Debug, Clone, Default)]
pub struct GcOptions {
    pub max_bytes: Option<u64>,
    pub max_age: Option<Duration>,
}

/// Shared lease guard held by active builds, tests, doctests, and `mitts run`.
#[allow(dead_code)]
pub struct CacheLease(Option<FileLock>);

impl CacheLease {
    pub fn acquire(cache_dir: Option<&std::path::Path>) -> Self {
        let root = super::cache_root::resolve(cache_dir);
        Self(FileLock::acquire_shared(&root.join(".gc.lock")).ok())
    }

    pub fn acquire_for_cas_root(cas_root: &std::path::Path) -> Self {
        Self(FileLock::acquire_shared(&CacheGc::gc_lock_path_for_cas_root(cas_root)).ok())
    }
}

pub struct CacheGc<'a> {
    cas: &'a ContentAddressedStore,
    ac: &'a ActionCache,
}

impl<'a> CacheGc<'a> {
    pub fn new(cas: &'a ContentAddressedStore, ac: &'a ActionCache) -> Self {
        Self { cas, ac }
    }

    pub fn gc_lock_path_for_cas_root(cas_root: &std::path::Path) -> PathBuf {
        super::cache_root::from_cas_root(cas_root).join(".gc.lock")
    }

    pub fn gc_lock_path(&self) -> PathBuf {
        Self::gc_lock_path_for_cas_root(self.cas.root())
    }

    fn active_locks(&self) -> HashSet<String> {
        super::cache_layout::entries(self.ac.locks_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|e| e == "lock")
                    && matches!(FileLock::try_acquire_exclusive(p), Ok(None))
            })
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
            .collect()
    }

    fn active_cas_hashes(&self, active_keys: &HashSet<String>) -> HashSet<String> {
        active_keys
            .iter()
            .filter_map(|k| self.ac.read_id(k))
            .flat_map(|e| e.outputs.into_iter().map(|o| o.cas_hash))
            .collect()
    }

    pub fn prune(&self, opts: &GcOptions) -> Result<GcReport> {
        if !regular_dir(self.cas.objects_dir())? {
            return Ok(GcReport::default());
        }
        prune_set(
            self.cas.cache_root(),
            std::slice::from_ref(self),
            opts,
            false,
            false,
        )
    }
}

fn regular_dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(meta.is_dir(), "not a cache directory: {}", path.display());
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn inspect_store(root: &Path, scoped: bool) -> Result<Option<Stores>> {
    let cas = root.join("cas");
    let ac = root.join(if scoped { "actions" } else { "ac" });
    let has_cas = regular_dir(&cas)?;
    let has_ac = regular_dir(&ac)?;
    if !has_cas && !has_ac {
        return Ok(None);
    }
    // Reject redirected stores before the first deletion. Inspection must
    // not create an empty pre-v2 tree or modify another toolchain.
    for path in [
        root.join("locks"),
        ac.join("manifests"),
        cas.join("tmp"),
        cas.join("artifacts"),
        cas.join("artifacts-meta"),
        cas.join("build_scripts"),
        cas.join("metadata"),
    ] {
        regular_dir(&path)?;
    }
    if !scoped {
        regular_dir(&cas.join("objects"))?;
    }
    Ok(Some(Stores {
        cas: ContentAddressedStore::layout(cas, scoped),
        ac: ActionCache::layout(ac, scoped.then_some(ActionNames::Digest)),
    }))
}

/// A single disk budget covers all toolchains. Include the pre-v2 store
/// only if it exists. Merely inspecting a v2 cache never recreates it.
pub fn prune_root(root: &Path, opts: &GcOptions, legacy_only: bool) -> Result<GcReport> {
    if !root.try_exists()? {
        // Windows can also report "path not found" below a regular file.
        // Distinguish an unused cache from an invalid destination.
        for parent in root.ancestors().skip(1) {
            if parent.try_exists()? {
                anyhow::ensure!(parent.is_dir(), "invalid cache root: {}", root.display());
                break;
            }
        }
        return Ok(GcReport::default());
    }
    let mut stores = Vec::new();
    stores.extend(inspect_store(root, false)?);
    if !legacy_only {
        for namespace in cache_namespace::list(root)? {
            stores.extend(inspect_store(&namespace.path(root), true)?);
        }
    }
    let views: Vec<_> = stores.iter().map(|s| CacheGc::new(&s.cas, &s.ac)).collect();
    prune_set(root, &views, opts, legacy_only, true)
}

struct Object {
    path: PathBuf,
    hash: String,
    size: u64,
    mtime: SystemTime,
    ino_key: (u64, u64),
    linked: bool,
}

struct Inventory<'a> {
    cache: &'a CacheGc<'a>,
    objects: Vec<Object>,
    active: HashSet<String>,
    protected: HashSet<String>,
    pruned: HashSet<String>,
    reclaim: bool,
}

impl<'a> Inventory<'a> {
    fn scan(cache: &'a CacheGc<'a>, held: bool) -> Result<Self> {
        let root = cache.cas.root();
        crate::adapter::rust::build_deps::sweep_dead_in(&root.join("tmp"));
        let reclaim = !held && root.join(".pending-shard-cleanup").is_file();
        let active = cache.active_locks();
        let protected = cache.active_cas_hashes(&active);
        let dir = cache.cas.objects_dir();
        let mut objects = Vec::new();
        let entries = match super::cache_layout::scan(dir, reclaim) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| format!("Failed to read CAS objects dir {dir:?}"))
            }
        };
        for entry in entries.into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(hash) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            // A versioned CAS also holds staging and auxiliary data.
            if super::cache_layout::levels(hash).is_none()
                || (dir == root && path.parent() == Some(dir))
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let (ino_key, linked) =
                super::file_id::of(&path).map_or(((0, 0), false), |id| (id.key(), id.nlink > 1));
            objects.push(Object {
                hash: hash.into(),
                path,
                size: meta.len(),
                mtime: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ino_key,
                linked,
            });
        }
        Ok(Self {
            cache,
            objects,
            active,
            protected,
            pruned: HashSet::new(),
            reclaim,
        })
    }

    fn evict(&mut self, i: usize, held: bool, grace: Duration, now: SystemTime) -> u64 {
        let obj = &self.objects[i];
        if self.pruned.contains(&obj.hash) || self.protected.contains(&obj.hash) {
            return 0;
        }
        if held
            && (obj.linked
                || now
                    .duration_since(obj.mtime)
                    .map_or(true, |age| age < grace)
                || super::file_id::of(&obj.path).is_some_and(|id| id.nlink > 1))
        {
            return 0;
        }
        if !super::unlink::removed(&obj.path) {
            return 0;
        }
        if !held {
            super::cache_layout::trim(self.cache.cas.objects_dir(), &obj.path);
        }
        self.pruned.insert(obj.hash.clone());
        obj.size
    }
}

fn prune_set(
    root: &Path,
    caches: &[CacheGc<'_>],
    opts: &GcOptions,
    legacy_only: bool,
    entire_root: bool,
) -> Result<GcReport> {
    let lock = FileLock::try_acquire_exclusive(&root.join(".gc.lock"))?;
    let held = lock.is_none();
    if legacy_only && held {
        anyhow::bail!("cache is in use, legacy cleanup skipped");
    }
    let sources = root.join(super::cache_root::SOURCES_DIR);
    if !legacy_only && sources.is_dir() {
        if let Ok(store) = super::source_store::SourceStore::new(sources) {
            let _ = store.cleanup_dead_staging();
        }
    }
    let mut groups: Vec<_> = caches
        .iter()
        .map(|c| Inventory::scan(c, held))
        .collect::<Result<_>>()?;
    if legacy_only && groups.iter().any(|g| !g.active.is_empty()) {
        anyhow::bail!("cache has active locks, legacy cleanup skipped");
    }
    let now = SystemTime::now();
    let mut total: u64 = groups.iter().flat_map(|g| &g.objects).map(|o| o.size).sum();
    let mut report = GcReport {
        objects_examined: groups.iter().map(|s| s.objects.len()).sum(),
        build_held_cache: held,
        ..Default::default()
    };
    if let Some(age) = opts.max_age {
        for g in &mut groups {
            for i in 0..g.objects.len() {
                if now
                    .duration_since(g.objects[i].mtime)
                    .is_ok_and(|a| a > age)
                {
                    total = total.saturating_sub(g.evict(i, held, eviction::LEASE_GRACE, now));
                }
            }
        }
    }
    if let Some(max) = opts.max_bytes.filter(|m| total > *m) {
        let mut order = Vec::new();
        for (s, g) in groups.iter().enumerate() {
            let mtimes: std::collections::HashMap<_, _> = g
                .objects
                .iter()
                .map(|o| (o.hash.as_str(), o.mtime))
                .collect();
            let old = eviction::superseded_executables(g.cache.ac, |h| mtimes.get(h).copied());
            let scoped = g.cache.cas.objects_dir() == g.cache.cas.root();
            for (i, obj) in g.objects.iter().enumerate() {
                if !g.pruned.contains(&obj.hash) {
                    order.push((scoped, !old.contains(&obj.hash), obj.mtime, s, i));
                }
            }
        }
        order.sort_unstable();
        for grace in [eviction::LEASE_GRACE, eviction::OVER_LIMIT_GRACE] {
            for &(_, _, _, s, i) in &order {
                if total <= max {
                    break;
                }
                total = total.saturating_sub(groups[s].evict(i, held, grace, now));
            }
            if !held || total <= max {
                break;
            }
        }
    }
    // Split DWARF names live at the global root. One namespace alone
    // must never remove a directory used by another namespace.
    if !legacy_only
        && !held
        && groups.iter().all(|g| g.active.is_empty())
        && (opts.max_bytes.is_some() || opts.max_age.is_some())
        && (entire_root || !root.join(cache_namespace::VERSION).exists())
    {
        let remaining = groups
            .iter()
            .flat_map(|g| {
                g.objects
                    .iter()
                    .filter(|o| !g.pruned.contains(&o.hash))
                    .map(|o| o.hash.as_str())
            })
            .collect();
        crate::adapter::rust::split_dwarf_dir::prune(root, &remaining, now);
    }
    for group in groups {
        group.sweep(opts, &mut report, now, legacy_only);
    }
    Ok(report)
}

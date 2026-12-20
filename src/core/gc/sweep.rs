// Mitts Build — clean aliases and actions within one cache namespace.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{GcOptions, GcReport, Inventory};
use crate::core::unlink::removed as remove_readonly_file;
use std::collections::HashSet;
use std::fs;
use std::time::{Duration, SystemTime};

pub(crate) fn named_artifact(name: &str) -> bool {
    let Some((stem, _)) = name.rsplit_once('.') else {
        return false;
    };
    stem.starts_with("lib")
        && stem.rsplit_once('-').is_some_and(|(_, id)| {
            (8..=16).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

fn remove_legacy_manifests(ac: &crate::core::ActionCache) {
    use crate::core::{action_manifest::ActionManifest, cache_layout};
    let root = ac.manifest_dir();
    if let Ok(entries) = cache_layout::entries(ac.manifest_dir()) {
        for path in entries.flatten().map(|e| e.path()) {
            if path.extension().is_some_and(|ext| ext == "json")
                && ActionManifest::from_file(&path)
                    .ok()
                    .flatten()
                    .is_some_and(|m| ac.manifest_path(&m.base_key) == path)
                && fs::remove_file(&path).is_ok()
            {
                cache_layout::trim(&root, &path);
            }
        }
    }
}

fn remove_legacy_metadata(cas: &std::path::Path) {
    use crate::core::cache_layout;
    let dir = cas.join("metadata");
    let Ok(files) = cache_layout::entries(&dir) else {
        return;
    };
    for path in files.flatten().map(|e| e.path()) {
        if path.extension().is_some_and(|e| e == "toml")
            && path
                .file_stem()
                .and_then(|n| n.to_str())
                .and_then(cache_layout::levels)
                .is_some()
            && fs::remove_file(&path).is_ok()
        {
            cache_layout::trim(&dir, &path);
        }
    }
}

impl Inventory<'_> {
    pub(super) fn sweep(
        &self,
        opts: &GcOptions,
        report: &mut GcReport,
        now: SystemTime,
        legacy_only: bool,
    ) {
        let has_active_lease = report.build_held_cache;
        let objects = &self.objects;
        let active_keys = &self.active;
        let pruned_hashes = &self.pruned;
        let reclaim = self.reclaim;
        let pending = self.cache.cas.root().join(".pending-shard-cleanup");
        let mut bytes_freed: u64 = objects
            .iter()
            .filter(|o| pruned_hashes.contains(&o.hash))
            .map(|o| o.size)
            .sum();
        let mut total_bytes: u64 = objects.iter().map(|o| o.size).sum::<u64>() - bytes_freed;
        // 3. Clean orphaned artifacts links and dead action cache entries
        let artifact_dirs = [
            self.cache.cas.root().join("artifacts"),
            self.cache.cas.root().join("artifacts-meta"),
        ];
        if !has_active_lease
            && active_keys.is_empty()
            && (!pruned_hashes.is_empty() || opts.max_bytes.is_some() || opts.max_age.is_some())
        {
            let remaining_hashes: HashSet<&str> = objects
                .iter()
                .filter(|o| !pruned_hashes.contains(&o.hash))
                .map(|o| o.hash.as_str())
                .collect();
            let remaining_inodes: HashSet<(u64, u64)> = objects
                .iter()
                .filter(|o| !pruned_hashes.contains(&o.hash))
                .map(|o| o.ino_key)
                .collect();
            let mut counted_inodes: HashSet<(u64, u64)> =
                objects.iter().map(|o| o.ino_key).collect();
            for (artifacts_dir, path) in artifact_dirs
                .iter()
                .filter(|d| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()))
                .filter_map(|d| fs::read_dir(d).ok().map(move |it| (d, it)))
                .flat_map(|(d, it)| {
                    it.flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                        .map(move |e| (d, e.path()))
                })
            {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with(".tmp_") {
                    if fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|mt| now.duration_since(mt).ok())
                        .is_some_and(|age| age > Duration::from_secs(3600))
                    {
                        let _ = remove_readonly_file(&path);
                    }
                    continue;
                }
                if let Some(art_name) = name
                    .strip_prefix('.')
                    .and_then(|s| s.strip_suffix(".cas_hash"))
                {
                    if named_artifact(art_name)
                        && !artifacts_dir.join(art_name).exists()
                        && !remaining_hashes
                            .contains(fs::read_to_string(&path).unwrap_or_default().trim())
                    {
                        let _ = remove_readonly_file(&path);
                    }
                    continue;
                }
                if !named_artifact(name) {
                    continue;
                }
                let sidecar = artifacts_dir.join(format!(".{name}.cas_hash"));
                let is_orphaned = if sidecar.is_file() {
                    !remaining_hashes
                        .contains(fs::read_to_string(&sidecar).unwrap_or_default().trim())
                } else {
                    crate::core::file_id::of(&path)
                        .is_some_and(|id| id.nlink <= 1 || !remaining_inodes.contains(&id.key()))
                };
                if is_orphaned {
                    let id = crate::core::file_id::of(&path);
                    let size = fs::metadata(&path).map_or(0, |m| m.len());
                    if remove_readonly_file(&path) {
                        let _ = remove_readonly_file(&sidecar);
                        if id.is_some_and(|id| counted_inodes.insert(id.key())) {
                            bytes_freed += size;
                        }
                    }
                }
            }
        } else if !pruned_hashes.is_empty() {
            let still_linked: HashSet<(u64, u64)> = artifact_dirs
                .iter()
                .filter_map(|d| fs::read_dir(d).ok())
                .flatten()
                .flatten()
                .filter_map(|e| crate::core::file_id::of(&e.path()).map(|id| id.key()))
                .collect();
            for obj in objects
                .iter()
                .filter(|o| pruned_hashes.contains(&o.hash) && still_linked.contains(&o.ino_key))
            {
                bytes_freed = bytes_freed.saturating_sub(obj.size);
                total_bytes += obj.size;
            }
        }

        if has_active_lease && !pruned_hashes.is_empty() {
            let _ = fs::File::create_new(&pending);
        }
        if legacy_only {
            remove_legacy_manifests(self.cache.ac);
            remove_legacy_metadata(self.cache.cas.root());
        }
        if legacy_only || reclaim || !pruned_hashes.is_empty() {
            if let Ok(entries) = crate::core::cache_layout::scan(self.cache.ac.root(), reclaim) {
                for p in entries.flatten().map(|e| e.path()) {
                    if !legacy_only && pruned_hashes.is_empty() {
                        continue;
                    }
                    let Some(key) = self.cache.ac.file_id(&p) else {
                        continue;
                    };
                    if active_keys.contains(key) {
                        continue;
                    }
                    let evicted = self.cache.ac.read_id(key).is_some_and(|e| {
                        (legacy_only && self.cache.ac.entry_path(&e.action_key) == p)
                            || e.outputs
                                .iter()
                                .any(|o| pruned_hashes.contains(&o.cas_hash))
                    });
                    if evicted && fs::remove_file(&p).is_ok() && !has_active_lease {
                        crate::core::cache_layout::trim(self.cache.ac.root(), &p);
                    }
                }
                if reclaim {
                    let _ = fs::remove_file(&pending);
                }
            }
        }

        // 4. Prune build_scripts entries older than max_age
        if let Some(max_age) = opts.max_age {
            let rm_ro = crate::adapter::rust::build_script_cas::remove_dir_all_readonly_safe;
            if let Ok(base_entries) = fs::read_dir(self.cache.cas.root().join("build_scripts")) {
                for base_path in base_entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
                {
                    let Ok(exec_entries) = fs::read_dir(&base_path) else {
                        continue;
                    };
                    let mut remaining_entries = 0;
                    for exec_path in exec_entries.flatten().map(|e| e.path()) {
                        if !fs::symlink_metadata(&exec_path).is_ok_and(|m| m.is_dir()) {
                            continue;
                        }
                        let fname = exec_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        if legacy_only && !exec_path.join("meta.toml").is_file() {
                            continue;
                        }
                        if fname.starts_with(".gc.") {
                            let _ = rm_ro(&exec_path);
                            continue;
                        }
                        if fname.starts_with(".tmp.") {
                            if fs::metadata(&exec_path)
                                .and_then(|m| m.modified())
                                .ok()
                                .and_then(|mt| now.duration_since(mt).ok())
                                .is_some_and(|age| age > Duration::from_secs(3600))
                            {
                                let _ = rm_ro(&exec_path);
                            }
                            continue;
                        }
                        if fname.starts_with('.') || !exec_path.is_dir() {
                            continue;
                        }
                        let effective_time = fs::metadata(exec_path.join(".last_used"))
                            .or_else(|_| fs::metadata(&exec_path))
                            .and_then(|m| m.modified())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        let effective_max_age = if active_keys.is_empty() && !has_active_lease {
                            max_age
                        } else {
                            max_age.max(Duration::from_secs(3600))
                        };
                        if now
                            .duration_since(effective_time)
                            .is_ok_and(|age| age > effective_max_age)
                        {
                            let gc_temp =
                                base_path.join(format!(".gc.{fname}.{}", std::process::id()));
                            if fs::rename(&exec_path, &gc_temp).is_ok() {
                                let _ = rm_ro(&gc_temp);
                                continue;
                            }
                        }
                        remaining_entries += 1;
                    }
                    if remaining_entries == 0 {
                        let _ = fs::remove_dir(&base_path);
                    }
                }
            }
        }
        report.objects_pruned += pruned_hashes.len();
        report.bytes_freed += bytes_freed;
        report.bytes_retained += total_bytes;
    }
}

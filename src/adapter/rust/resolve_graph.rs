/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependency graph a lockfile pins, resolved the way Cargo resolves it: every
//! requirement picks the highest non-yanked version it allows, features flow along the
//! edges, and an optional dependency enters the graph only when a feature turns it on.
//! Requirements that overlap one compatibility range share one version; incompatible
//! ones get their own. A patched package takes the place of the versions it stands for.
//!
//! [`packages`] knows which versions there are, and [`search`] puts the graph together.

use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::local_packages::LocalPackages;
use super::lockfile::{CargoLock, CargoLockPackage};
use super::resolver::{ManifestDirectDep, NativeResolver};
use super::sparse_index::SparseIndexEntry;
use packages::{Id, Packages, ROOT};

pub(crate) mod entries;
mod package;
mod packages;
mod requirement;
mod search;
mod state;

pub(crate) use package::features_of;

/// Where a package comes from, and its name.
type Key = (String, String);

/// A source, a package name and a requirement.
pub(crate) type Asked = (Key, String);

/// What requirements resolve to.
pub(crate) struct Graph {
    /// With every dependency entry written in full (see [`entries`]).
    pub lock: CargoLock,
    /// The entry that each of the roots got.
    pub answers: HashMap<Asked, String>,
}

/// An index answered that it does not have the crate: no failure of the index, so the search can
/// try to do without what asks for it.
#[derive(Debug)]
pub(crate) struct NotInIndex(pub(crate) String);

impl std::fmt::Display for NotInIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotInIndex {}

impl NativeResolver {
    /// `links`: the native libraries that members link, and the member.
    pub(crate) fn resolve_graph(
        &self,
        roots: &[ManifestDirectDep],
        links: &[(String, Key)],
        offline: bool,
    ) -> Result<Graph> {
        let mut local = self.local_packages.lock().unwrap();
        let local = local.get_or_insert_with(|| {
            let config = self.config.lock().unwrap().clone();
            let pins = self.git_pins.lock().unwrap().clone();
            LocalPackages::new(self.cache_dir.as_deref(), config, pins)
        });
        let mut packages = Packages::new(self, local, roots, offline);
        packages.read_ahead();
        let state = search::find(&mut packages, links)?;
        let patches = packages.all_patches()?;

        let entry = |id: Id| {
            let listed = packages.get(id);
            let source = listed.source.as_deref();
            entries::full(&listed.entry.name, &listed.entry.vers, source)
        };
        let mut dependencies: HashMap<Id, Vec<String>> = HashMap::new();
        let mut answers = HashMap::new();
        for (parent, dep, child) in &state.edges {
            if *parent == ROOT {
                answers.insert(dep.asked.clone(), entry(*child));
            } else {
                let own = dependencies.entry(*parent).or_default();
                own.push(entry(*child));
            }
        }
        let in_graph = state.all();
        let locked = |id: Id, dependencies: Vec<String>| {
            let listed = packages.get(id);
            let checksum = &listed.entry.cksum;
            CargoLockPackage {
                name: listed.entry.name.clone(),
                version: listed.entry.vers.clone(),
                source: listed.source.clone(),
                checksum: (!checksum.is_empty()).then(|| checksum.clone()),
                dependencies,
            }
        };
        let own = in_graph.iter().filter(|id| **id != ROOT);
        let own = own.map(|id| locked(*id, dependencies.remove(id).unwrap_or_default()));
        let mut lock = CargoLock {
            version: 3,
            packages: own.collect(),
            unused_patches: Vec::new(),
        };
        lock.packages.sort_by(entries::compare);
        // Cargo notes the patches that no requirement took.
        let unused = patches.iter().filter(|id| !in_graph.contains(id));
        lock.unused_patches = unused.map(|id| locked(*id, Vec::new())).collect();
        lock.unused_patches.sort_by(entries::compare);
        Ok(Graph { lock, answers })
    }

    /// What the indexes have for each of `keys`, in parallel when there are several.
    fn fetch_entries(&self, keys: &[Key], offline: bool) -> Vec<Result<Vec<SparseIndexEntry>>> {
        // A crate that the index does not have has no versions. The search can then do without
        // the version that asks for it.
        let fetch = |(source, name): &Key| {
            let index = self.source_for(source);
            match index.and_then(|index| index.versions(name, offline)) {
                Err(error) if error.is::<NotInIndex>() => Ok(Vec::new()),
                other => other,
            }
        };
        if keys.len() < 2 {
            return keys.iter().map(fetch).collect();
        }
        let next = AtomicUsize::new(0);
        let results = Mutex::new(Vec::new());
        std::thread::scope(|threads| {
            for _ in 0..keys.len().min(32) {
                threads.spawn(|| loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(key) = keys.get(at) else { break };
                    let fetched = fetch(key);
                    results.lock().unwrap().push((at, fetched));
                });
            }
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by_key(|(at, _)| *at);
        debug_assert_eq!(results.len(), keys.len());
        results.into_iter().map(|(_, fetched)| fetched).collect()
    }
}

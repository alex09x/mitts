/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! All versions of the packages that the search meets, and for each requirement those that
//! answer it, the best first.

use anyhow::{anyhow, Context, Result};
use semver::Version;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::super::local_packages::{is_local, named_source, LocalPackages};
use super::super::manifest_models::TomlDetailedDep;
use super::super::patch_resolve::PatchSet;
use super::super::resolver::{ManifestDirectDep, NativeResolver};
use super::super::rust_version::{suits, Release};
use super::super::sparse_index::SparseIndexEntry;
use super::package::{features_of, Dep, Needs, Package};
use super::requirement::{range, req_of, Range};
use super::{Asked, Key};

/// The place of a version in [`Packages`].
pub(super) type Id = usize;

/// The members of the workspace, as one package with all of their dependencies.
pub(super) const ROOT: Id = 0;

pub(super) struct Listed {
    pub(super) key: Rc<Key>,
    pub(super) version: Version,
    pub(super) entry: SparseIndexEntry,
    /// As a lockfile names it.
    pub(super) source: Option<String>,
    /// Only one version of a package can be in the graph for each compatibility range.
    pub(super) slot: usize,
    package: OnceCell<Rc<Package>>,
}

/// A dependency to answer: the features that it asks for, and what can answer it.
#[derive(Clone)]
pub(super) struct Want {
    pub(super) dep: Rc<Dep>,
    /// Two that ask for the same, features included, share a number.
    pub(super) number: usize,
    pub(super) features: Rc<Vec<String>>,
    pub(super) candidates: Rc<Vec<Id>>,
}

/// What a version of a package brings into the graph with some features on.
pub(super) struct Brought {
    pub(super) features: BTreeSet<String>,
    /// Those with the fewest candidates first.
    pub(super) wants: Vec<Want>,
}

type With = (Id, Rc<Vec<String>>, bool);

pub(super) struct Packages<'r> {
    resolver: &'r NativeResolver,
    offline: bool,
    local: &'r mut LocalPackages,
    patches: PatchSet,
    /// The versions that an existing lockfile has.
    locked: HashMap<Key, Vec<String>>,
    rust_versions: Vec<Release>,
    all: Vec<Listed>,
    /// What an index has, or why it could not be read.
    published: HashMap<Key, Result<Vec<Id>>>,
    /// Git and path packages.
    single: HashMap<Key, Id>,
    slots: HashMap<Key, Vec<(Range, usize)>>,
    slot_count: usize,
    numbers: HashMap<(Asked, Rc<Vec<String>>, bool), usize>,
    candidates: HashMap<Asked, Rc<Vec<Id>>>,
    brought: HashMap<With, Rc<Brought>>,
    /// Errors of indexes that a patch made up for. They matter if the search finds nothing.
    pub(super) unread: BTreeSet<String>,
}

impl<'r> Packages<'r> {
    pub(super) fn new(
        resolver: &'r NativeResolver,
        local: &'r mut LocalPackages,
        roots: &[ManifestDirectDep],
        offline: bool,
    ) -> Self {
        let mut packages = Self {
            resolver,
            offline,
            local,
            patches: resolver.patches.lock().unwrap().clone(),
            locked: resolver.preferred.lock().unwrap().clone(),
            rust_versions: resolver.rust_versions.lock().unwrap().clone(),
            all: Vec::new(),
            published: HashMap::new(),
            single: HashMap::new(),
            slots: HashMap::new(),
            slot_count: 0,
            numbers: HashMap::new(),
            candidates: HashMap::new(),
            brought: HashMap::new(),
            unread: BTreeSet::new(),
        };
        let deps = roots.iter().map(|root| {
            let asked = ((root.source.clone(), root.name.clone()), root.req.clone());
            Rc::new(Dep {
                asked,
                name: root.name.clone(),
                optional: false,
                features: root.features.clone(),
                default_features: root.default_features,
            })
        });
        let package = Package {
            deps: deps.collect(),
            ..Default::default()
        };
        let root = SparseIndexEntry::unpublished("the workspace", "0.0.0");
        let id = packages.list(&Default::default(), root, None);
        debug_assert_eq!(id, ROOT);
        let _ = packages.all[id].package.set(Rc::new(package));
        packages
    }

    pub(super) fn get(&self, id: Id) -> &Listed {
        &self.all[id]
    }

    /// Whether `id`, which is in the graph, has a `default` feature.
    pub(super) fn has_default(&self, id: Id) -> bool {
        let package = self.all[id].package.get();
        package.is_some_and(|package| package.features.contains_key("default"))
    }

    pub(super) fn slot(&mut self, key: &Key, version: &Version) -> usize {
        let range = range(version);
        if !self.slots.contains_key(key) {
            self.slots.insert(key.clone(), Vec::new());
        }
        let known = self.slots.get_mut(key).unwrap();
        if let Some((_, slot)) = known.iter().find(|(of, _)| *of == range) {
            return *slot;
        }
        known.push((range, self.slot_count));
        self.slot_count += 1;
        self.slot_count - 1
    }

    fn list(&mut self, key: &Rc<Key>, entry: SparseIndexEntry, source: Option<String>) -> Id {
        // A version that does not follow semver answers nothing (see `candidates`).
        let version = Version::parse(&entry.vers).unwrap_or(Version::new(0, 0, 0));
        let slot = self.slot(key, &version);
        self.all.push(Listed {
            key: key.clone(),
            slot,
            version,
            entry,
            source,
            package: OnceCell::new(),
        });
        self.all.len() - 1
    }

    fn package(&self, id: Id) -> Rc<Package> {
        let Listed {
            key,
            entry,
            package,
            ..
        } = &self.all[id];
        let make = || {
            let deps = entry.deps.iter();
            let deps = deps.filter(|dep| dep.kind.as_deref() != Some("dev"));
            let deps = deps.map(|dep| {
                let source = dep.registry.as_deref().map(named_source);
                let name = dep.package.as_ref().unwrap_or(&dep.name).clone();
                let from = (source.unwrap_or_else(|| key.0.clone()), name);
                Rc::new(Dep {
                    asked: (from, dep.req.clone()),
                    name: dep.name.clone(),
                    optional: dep.optional,
                    features: dep.features.clone(),
                    default_features: dep.default_features,
                })
            });
            Rc::new(Package {
                deps: deps.collect(),
                features: features_of(entry),
            })
        };
        package.get_or_init(make).clone()
    }

    /// Reads what the indexes have for `keys`, many at a time.
    fn load(&mut self, keys: impl Iterator<Item = Key>) {
        let missing = keys.filter(|key| !is_local(&key.0) && !self.published.contains_key(key));
        let missing: Vec<Key> = missing.collect::<BTreeSet<_>>().into_iter().collect();
        let fetched = self.resolver.fetch_entries(&missing, self.offline);
        for (key, entries) in missing.into_iter().zip(fetched) {
            let shared = Rc::new(key.clone());
            let ids = entries.map(|entries| {
                let list = |entry| self.list(&shared, entry, Some(key.0.clone()));
                entries.into_iter().map(list).collect()
            });
            self.published.insert(key, ids);
        }
    }

    /// A git or path package.
    fn single(&mut self, key: &Key) -> Result<Id> {
        if let Some(id) = self.single.get(key) {
            return Ok(*id);
        }
        let package = self.local.get(key, self.offline)?;
        let (entry, source) = (package.entry.clone(), package.source.clone());
        let id = self.list(&Rc::new(key.clone()), entry, source);
        self.single.insert(key.clone(), id);
        Ok(id)
    }

    /// The package that `[patch]` puts in the place of `key`.
    fn patch(&mut self, key: &Key) -> Result<Option<Id>> {
        let Some((dir, dep)) = self.patches.get(&key.0, &key.1).cloned() else {
            return Ok(None);
        };
        self.of_patch(&key.1, &dir, &dep).map(Some)
    }

    fn of_patch(&mut self, name: &str, dir: &Path, dep: &TomlDetailedDep) -> Result<Id> {
        let package = dep.package_name.as_deref().unwrap_or(name);
        let key = (self.local.source_of(dep, dir)?, package.to_string());
        let id = self.single(&key);
        id.with_context(|| format!("patch for `{name}`"))
    }

    /// Everything that the manifest patches with.
    pub(super) fn all_patches(&mut self) -> Result<Vec<Id>> {
        let patches = self.patches.clone();
        let all = patches.all().into_iter();
        all.map(|(name, (dir, dep))| self.of_patch(name, dir, dep))
            .collect()
    }

    /// What answers `asked`, in the order in which Cargo tries it: what the lockfile has, a patch,
    /// then the versions that suit the Rust version of the most members, the highest first.
    pub(super) fn candidates(&mut self, asked: &Asked) -> Result<Rc<Vec<Id>>> {
        if let Some(known) = self.candidates.get(asked) {
            return Ok(known.clone());
        }
        let (key, req) = asked;
        let requirement = req_of(req);
        // An empty one takes every version, also a pre-release.
        let accepts = |version: &Version| req.is_empty() || requirement.matches(version);
        let patch = self.patch(key)?;
        let patch = patch.filter(|patch| accepts(&self.all[*patch].version));
        let mut found: Vec<Id> = patch.into_iter().collect();
        if is_local(&key.0) {
            if patch.is_none() {
                let own = self.single(key)?;
                found.extend(Some(own).filter(|own| accepts(&self.all[*own].version)));
            }
        } else {
            self.load(std::iter::once(key.clone()));
            let published = match &self.published[key] {
                Ok(ids) => ids.as_slice(),
                // A patched crate may exist nowhere else.
                Err(error) if patch.is_some() => {
                    let unread = format!("the versions of `{}` were not read: {error:#}", key.1);
                    self.unread.insert(unread);
                    &[]
                }
                Err(_) => {
                    let failed = self.published.remove(key).unwrap().unwrap_err();
                    return Err(match self.patch(key)? {
                        Some(_) => {
                            let refused = self.why_none(asked);
                            anyhow!("{refused}, and there is no other: {failed:#}")
                        }
                        None => failed,
                    });
                }
            };
            let locked = self.locked.get(key).map(Vec::as_slice).unwrap_or_default();
            let patched = patch.map(|patch| self.all[patch].version.clone());
            let rank = |id: &Id| {
                let Listed { version, entry, .. } = &self.all[*id];
                let is_locked = locked.contains(&entry.vers);
                let suited = suits(entry.rust_version.as_deref(), &self.rust_versions);
                let first = (is_locked, Some(*id) == patch);
                (first, suited, version)
            };
            found.extend(published.iter().filter(|id| {
                let Listed { version, entry, .. } = &self.all[**id];
                let is_there = !entry.yanked || locked.contains(&entry.vers);
                let is_semver = version.major + version.minor + version.patch > 0
                    || Version::parse(&entry.vers).is_ok();
                let is_new = Some(version) != patched.as_ref();
                is_there && is_new && is_semver && accepts(version)
            }));
            found.sort_by(|a, b| rank(b).cmp(&rank(a)));
        }
        let found = Rc::new(found);
        self.candidates.insert(asked.clone(), found.clone());
        Ok(found)
    }

    /// Why nothing answers `asked`.
    pub(super) fn why_none(&mut self, asked: &Asked) -> String {
        let ((source, name), req) = asked;
        let patch = self.patch(&asked.0).ok().flatten();
        let own = is_local(source)
            .then(|| self.single(&asked.0).ok())
            .flatten();
        if let Some(id) = patch.or(own) {
            let version = &self.all[id].entry.vers;
            let what = match patch {
                Some(_) => format!("patch for `{name}` has version"),
                None => format!("{name} in {source} is"),
            };
            return format!("{what} {version}, which does not satisfy the requirement `{req}`");
        }
        match self.published.get(&asked.0) {
            Some(Ok(ids)) if ids.is_empty() => "the crate is not in the index".to_string(),
            _ => format!("no non-yanked version satisfies {req}"),
        }
    }

    /// `Err` names a feature that the package does not have.
    pub(super) fn brought(
        &mut self,
        with: With,
    ) -> Result<std::result::Result<Rc<Brought>, String>> {
        if let Some(known) = self.brought.get(&with) {
            return Ok(Ok(known.clone()));
        }
        let (id, features, with_default) = &with;
        let needs = self.package(*id).needs(features, *with_default);
        let Needs { features, deps } = match needs {
            Ok(needs) => needs,
            Err(missing) => return Ok(Err(missing)),
        };
        self.load(deps.iter().map(|(dep, _)| dep.asked.0.clone()));
        let wants = deps.into_iter().map(|(dep, features)| {
            let features: Rc<Vec<String>> = Rc::new(features.into_iter().collect());
            let next = self.numbers.len();
            let same = (dep.asked.clone(), features.clone(), dep.default_features);
            Ok(Want {
                number: *self.numbers.entry(same).or_insert(next),
                candidates: self.candidates(&dep.asked)?,
                features,
                dep,
            })
        });
        let mut wants = wants.collect::<Result<Vec<Want>>>()?;
        wants.sort_by_key(|want| want.candidates.len());
        let brought = Rc::new(Brought { features, wants });
        self.brought.insert(with, brought.clone());
        Ok(Ok(brought))
    }

    /// Reads the index for all that is likely to be in the graph, many crates at a time. The
    /// search asks for one package after another.
    pub(super) fn read_ahead(&mut self) {
        let mut seen: HashSet<With> = HashSet::new();
        let mut wave: Vec<With> = vec![(ROOT, Rc::default(), false)];
        while !wave.is_empty() {
            let needs = wave.iter().filter_map(|(id, features, with_default)| {
                self.package(*id).needs(features, *with_default).ok()
            });
            let deps: Vec<_> = needs.flat_map(|needs| needs.deps).collect();
            self.load(deps.iter().map(|(dep, _)| dep.asked.0.clone()));
            wave.clear();
            for (dep, features) in deps {
                // The search meets the error if it gets there.
                let first = self.candidates(&dep.asked).ok();
                let Some(first) = first.and_then(|found| found.first().copied()) else {
                    continue;
                };
                let features = Rc::new(features.into_iter().collect());
                let with = (first, features, dep.default_features);
                if seen.insert(with.clone()) {
                    wave.push(with);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "packages_tests.rs"]
mod tests;

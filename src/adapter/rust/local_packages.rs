/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Packages that come with their manifest and not from an index: those of git repositories, and
//! those in directories that `[patch]` names. Each has one version. They enter the graph of
//! [`super::resolve_graph`] as an index entry made of the manifest, so features and optional
//! dependencies mean the same for them as for a published crate.
//!
//! A git dependency names a URL and a tag, branch or revision. `git ls-remote` turns that into a
//! commit once per resolution, and the checkout has the manifests.

use anyhow::{anyhow, bail, Context, Result};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::git_source::{resolve_reference, GitSource, GitSourceStore};
use super::manifest::CargoToml;
use super::manifest_models::{TomlDependency, TomlDetailedDep};
use super::planner_paths::normalize_lexically;
use super::registry_config::RegistryConfig;
use super::sparse_index::{SparseIndexDep, SparseIndexEntry};
use crate::core::cache_root::GIT_DIR;

/// The source of a package in a directory is this and the directory.
const PATH: &str = "path+";

/// Where a package comes from, and its name. For git that is the source without the commit.
type Key = (String, String);

/// Whether [`LocalPackages`] has the packages of `source`.
pub(super) fn is_local(source: &str) -> bool {
    source.starts_with(PATH) || source.starts_with("git+")
}

pub(crate) struct LocalPackage {
    pub entry: SparseIndexEntry,
    /// As a lockfile names it, with the commit; none for a directory.
    pub source: Option<String>,
}

pub(crate) struct LocalPackages {
    store: GitSourceStore,
    config: RegistryConfig,
    /// Commits that an existing lock pins, by source without the commit.
    pins: HashMap<String, String>,
    /// The commit and the checkout of a git source.
    repositories: HashMap<String, (GitSource, PathBuf)>,
    /// Where path dependencies said that packages of a repository are.
    dirs: HashMap<Key, PathBuf>,
    packages: HashMap<Key, Arc<LocalPackage>>,
}

impl LocalPackages {
    /// `pins`: a dependency found there keeps its commit without asking the remote, as Cargo
    /// keeps a locked git revision (#330).
    pub fn new(
        cache_dir: Option<&Path>,
        config: RegistryConfig,
        pins: HashMap<String, String>,
    ) -> Self {
        let root = cache_dir.map(|cache| cache.join(GIT_DIR));
        Self {
            store: GitSourceStore::new(root.unwrap_or_else(GitSourceStore::default_root)),
            config,
            pins,
            repositories: HashMap::new(),
            dirs: HashMap::new(),
            packages: HashMap::new(),
        }
    }

    /// The source that `dep`, declared in `dir`, is resolved from. Nothing is fetched for it.
    pub fn source_of(&self, dep: &TomlDetailedDep, dir: &Path) -> Result<String> {
        if let Some(path) = &dep.path {
            // A `..` left in the path made it a different directory from the workspace member
            // it names (issue 94).
            let dir = normalize_lexically(&dir.join(path));
            return Ok(format!("{PATH}{}", dir.display()));
        }
        match GitSource::of_dependency(dep) {
            Some(git) => Ok(git.unpinned()),
            None => self
                .config
                .lock_source_for_registry(dep.registry.as_deref()),
        }
    }

    pub fn get(&mut self, key: &Key, offline: bool) -> Result<Arc<LocalPackage>> {
        if let Some(package) = self.packages.get(key) {
            return Ok(package.clone());
        }
        let (source, name) = key;
        let package = match source.strip_prefix(PATH) {
            Some(dir) => LocalPackage {
                entry: self.entry(Path::new(dir), source, None)?,
                source: None,
            },
            None => {
                let (git, checkout) = self.repository(source, offline)?;
                let known = self.dirs.get(key).cloned();
                let dir = known.or_else(|| find_package_dir_by_name(&checkout, name));
                let dir = dir.ok_or_else(|| {
                    let (url, commit) = (&git.url, &git.precise);
                    anyhow!("git dependency {url}: commit {commit} has no package named {name}")
                })?;
                let entry = self.entry(&dir, source, Some((&git.url, &checkout)));
                LocalPackage {
                    entry: entry.with_context(|| format!("git dependency {}", git.url))?,
                    source: Some(git.lock_source()),
                }
            }
        };
        let package = Arc::new(package);
        self.packages.insert(key.clone(), package.clone());
        Ok(package)
    }

    fn repository(&mut self, source: &str, offline: bool) -> Result<(GitSource, PathBuf)> {
        if let Some(known) = self.repositories.get(source) {
            return Ok(known.clone());
        }
        let mut git = GitSource::parse_unpinned(source)
            .ok_or_else(|| anyhow!("{source} is not a git source"))?;
        git.precise = match self.pins.get(source) {
            Some(commit) => commit.clone(),
            None => resolve_reference(&self.store, &git.url, &git.reference, offline)?,
        };
        let checkout = self.store.ensure_checkout(&git, offline)?;
        let found = (git, checkout);
        self.repositories.insert(source.to_string(), found.clone());
        Ok(found)
    }

    /// The manifest in `dir` as an index entry. `repository`: the URL and the checkout that it
    /// belongs to; path dependencies stay in there.
    fn entry(
        &mut self,
        dir: &Path,
        source: &str,
        repository: Option<(&str, &Path)>,
    ) -> Result<SparseIndexEntry> {
        let manifest_path = dir.join("Cargo.toml");
        let mut toml = CargoToml::from_file(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        toml.resolve_inherited_workspace_fields(&manifest_path);
        let package = toml
            .package
            .as_ref()
            .ok_or_else(|| anyhow!("{} has no [package]", manifest_path.display()))?;

        let own = [
            (&toml.dependencies, None, None),
            (&toml.build_dependencies, Some("build"), None),
        ];
        let targets = toml.target.iter().flat_map(|(target, tables)| {
            [
                (&tables.dependencies, None, Some(target)),
                (&tables.build_dependencies, Some("build"), Some(target)),
            ]
        });
        let mut deps = Vec::new();
        for (table, kind, target) in own.into_iter().chain(targets) {
            for (key, dep) in table {
                let dep = &*detailed(dep);
                let mut from = self.source_of(dep, dir)?;
                if let (Some(path), Some((url, checkout))) = (&dep.path, repository) {
                    let dir = normalize_lexically(&dir.join(path));
                    if !dir.starts_with(normalize_lexically(checkout)) {
                        bail!("{key} points outside the repository {url} ({path})");
                    }
                    let name = dep.package_name.as_ref().unwrap_or(key);
                    from = source.to_string();
                    self.dirs.insert((from.clone(), name.clone()), dir);
                }
                deps.push(SparseIndexDep {
                    name: key.clone(),
                    req: requirement(dep, &from),
                    features: dep.features.clone().unwrap_or_default(),
                    optional: dep.optional == Some(true),
                    default_features: dep.default_features.unwrap_or(true),
                    target: target.cloned(),
                    kind: kind.map(str::to_string),
                    package: dep.package_name.clone(),
                    registry: Some(from),
                });
            }
        }
        // The tables have no order, and the order decides which of two equal answers is found.
        deps.sort_by(|a, b| (&a.name, &a.kind, &a.target).cmp(&(&b.name, &b.kind, &b.target)));
        Ok(SparseIndexEntry {
            name: package.name.clone(),
            vers: package.version.clone().unwrap_or("0.0.0".to_string()),
            deps,
            cksum: String::new(),
            yanked: false,
            features: toml.features.clone(),
            features2: HashMap::new(),
            rust_version: None,
        })
    }
}

/// `foo = "1"` is `foo = { version = "1" }`.
pub(super) fn detailed(dep: &TomlDependency) -> Cow<'_, TomlDetailedDep> {
    match dep {
        TomlDependency::Detailed(dep) => Cow::Borrowed(dep),
        TomlDependency::Simple(version) => Cow::Owned(TomlDetailedDep {
            version: Some(version.clone()),
            ..Default::default()
        }),
    }
}

/// The version requirement of `dep`. An empty one takes every version, also a pre-release: that
/// is what a git or path dependency without `version` means.
pub(super) fn requirement(dep: &TomlDetailedDep, source: &str) -> String {
    let any = if is_local(source) { "" } else { "*" };
    dep.version.clone().unwrap_or(any.to_string())
}

/// The source that an index entry or a [`LocalPackage`] names for a dependency: an index URL in
/// the one, a source in the other.
pub(super) fn named_source(name: &str) -> String {
    match is_local(name) || name.starts_with("registry+") {
        true => name.to_string(),
        false => super::registry_config::index_to_lock_source(name),
    }
}

/// The directory of the package called `name` inside a checkout: the root package, a
/// workspace member, or the shallowest package of that name anywhere in the tree (Cargo's
/// `read_packages`).
fn find_package_dir_by_name(checkout: &Path, name: &str) -> Option<PathBuf> {
    let root_manifest = checkout.join("Cargo.toml");
    // A repository may have no root manifest; a failed read would count as an unknown
    // input of the manifest snapshot.
    let root = root_manifest
        .is_file()
        .then(|| CargoToml::from_file(&root_manifest).ok())
        .flatten();
    if let Some(ref toml) = root {
        if toml.package.as_ref().is_some_and(|p| p.name == name) {
            return Some(checkout.to_path_buf());
        }
        if let Ok(members) = toml.discover_workspace_members(checkout) {
            if let Some((_, dir)) = members.iter().find(|(m, _)| m == name) {
                return Some(dir.clone());
            }
        }
    }
    // mimalloc keeps its crate in `contrib/rust`.
    super::source_lookup::search_checkout(checkout, |m| {
        CargoToml::from_file(m)
            .ok()
            .and_then(|t| t.package)
            .is_some_and(|p| p.name == name)
    })
}

#[cfg(test)]
mod tests {
    use super::super::registry_config::CRATES_IO_LOCK_SOURCE;
    use super::*;

    fn packages(cache: &Path) -> LocalPackages {
        LocalPackages::new(Some(cache), RegistryConfig::default(), HashMap::new())
    }

    #[test]
    fn a_manifest_becomes_an_index_entry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("kit");
        std::fs::create_dir(&dir).unwrap();
        let manifest = "[package]\nname = \"kit\"\nversion = \"1.2.3\"\n\
             [features]\nmore = [\"dep:b\"]\n\
             [dependencies]\na = \"1\"\nb = { version = \"2\", optional = true }\n\
             c = { path = \"../side/../c\", package = \"real-c\" }\n\
             [build-dependencies]\nd = { git = \"https://x.y/d\", branch = \"e/f\" }\n\
             [target.'cfg(unix)'.dependencies]\ng = { version = \"3\", default-features = false }\n\
             [dev-dependencies]\nh = \"4\"\n";
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        let key = (format!("{PATH}{}", dir.display()), "kit".to_string());
        let package = packages(temp.path()).get(&key, true).unwrap();
        let entry = &package.entry;
        assert_eq!((entry.name.as_str(), entry.vers.as_str()), ("kit", "1.2.3"));
        assert!(package.source.is_none() && entry.features["more"] == ["dep:b"]);
        let of = |dep: &SparseIndexDep| {
            let from = dep.registry.clone().unwrap();
            let from = from.replace(&temp.path().display().to_string(), "<T>");
            (dep.name.clone(), dep.req.clone(), from)
        };
        let named = |name: &str, req: &str, from: &str| (name.into(), req.into(), from.into());
        assert_eq!(
            entry
                .deps
                .iter()
                .map(of)
                .collect::<Vec<(String, String, String)>>(),
            [
                named("a", "1", CRATES_IO_LOCK_SOURCE),
                named("b", "2", CRATES_IO_LOCK_SOURCE),
                named("c", "", "path+<T>/c"),
                named("d", "", "git+https://x.y/d?branch=e%2Ff"),
                named("g", "3", CRATES_IO_LOCK_SOURCE),
            ]
        );
        assert!(entry.deps[1].optional && !entry.deps[0].optional);
        assert_eq!(entry.deps[2].package.as_deref(), Some("real-c"));
        assert_eq!(entry.deps[3].kind.as_deref(), Some("build"));
        assert_eq!(entry.deps[4].target.as_deref(), Some("cfg(unix)"));
        assert!(!entry.deps[4].default_features);
    }
}

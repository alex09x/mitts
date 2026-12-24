/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `[patch.<source>]`: a package of a registry or a git repository replaced by a git or path
//! package while the lockfile is resolved. It takes the place of the versions that the
//! requirement would accept from the source; a requirement it does not satisfy goes to the
//! source as before, as with Cargo.

use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::git_source::{repository_id, GitSource};
use super::manifest::CargoToml;
use super::manifest_models::{TomlDependency, TomlDetailedDep};
use super::registry_config::{index_to_lock_source, RegistryConfig, CRATES_IO_LOCK_SOURCE};

/// The `[patch]` tables of a root manifest, keyed by (lock source, package name). Whether the
/// URL of a table is that of a registry or of a repository is not known, so it is both.
#[derive(Debug, Clone, Default)]
pub struct PatchSet {
    map: HashMap<(String, String), (PathBuf, TomlDetailedDep)>,
}

impl PatchSet {
    pub fn from_manifest(
        toml: &CargoToml,
        manifest_dir: &Path,
        config: &RegistryConfig,
    ) -> Result<Self> {
        let mut map = HashMap::new();
        for (source_key, table) in &toml.patch {
            let lock_source = patch_source_id(config, source_key)?;
            let repository = format!("git+{}", repository_id(source_key));
            for (dep_name, dep_val) in table {
                let TomlDependency::Detailed(d) = dep_val else {
                    bail!("[patch.{source_key}] {dep_name}: a patch needs `path` or `git`");
                };
                if d.path.is_none() && d.git.is_none() {
                    bail!("[patch.{source_key}] {dep_name}: a patch needs `path` or `git`");
                }
                let pkg = d.package_name.clone().unwrap_or_else(|| dep_name.clone());
                let patch = (manifest_dir.to_path_buf(), d.clone());
                if source_key.contains("://") {
                    map.insert((repository.clone(), pkg.clone()), patch.clone());
                }
                map.insert((lock_source.clone(), pkg), patch);
            }
        }
        Ok(Self { map })
    }

    pub fn get(&self, source: &str, name: &str) -> Option<&(PathBuf, TomlDetailedDep)> {
        let source = match GitSource::parse_unpinned(source) {
            Some(git) => format!("git+{}", repository_id(&git.url)),
            None => source.to_string(),
        };
        self.map.get(&(source, name.to_string()))
    }

    /// Every patch once, with the name of its package, in a fixed order.
    pub(super) fn all(&self) -> Vec<(&str, &(PathBuf, TomlDetailedDep))> {
        let mut all: Vec<_> = self.map.iter().collect();
        all.sort_by_key(|(key, _)| *key);
        let mut seen = HashSet::new();
        all.retain(|((_, name), patch)| seen.insert(format!("{name} {patch:?}")));
        let patches = all.into_iter();
        patches
            .map(|((_, name), patch)| (name.as_str(), patch))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Package names that are patched from any source.
    pub fn names(&self) -> HashSet<String> {
        self.map.keys().map(|(_, n)| n.clone()).collect()
    }
}

/// `crates-io`, a registry name from `[registries]`, or an index URL.
fn patch_source_id(config: &RegistryConfig, key: &str) -> Result<String> {
    if key == "crates-io" {
        return Ok(CRATES_IO_LOCK_SOURCE.to_string());
    }
    if let Ok(source) = config.lock_source_for_registry(Some(key)) {
        return Ok(source);
    }
    if key.contains("://") {
        return Ok(index_to_lock_source(key));
    }
    bail!("[patch.{key}]: not `crates-io`, a registry from `[registries]` or an index URL")
}

/// The manifests of the path packages that the root manifest patches with. One that no
/// requirement took is no part of the build, but another version of it may be.
pub(super) fn path_patch_manifests(root_manifest: &Path) -> Vec<PathBuf> {
    let Ok(toml) = CargoToml::from_file(root_manifest) else {
        return Vec::new();
    };
    let root = root_manifest.parent().unwrap_or(Path::new("."));
    let patches = toml.patch.values().flat_map(|table| table.values());
    let paths = patches.filter_map(|patch| match patch {
        TomlDependency::Detailed(patch) => patch.path.as_ref(),
        TomlDependency::Simple(_) => None,
    });
    let dirs = paths.map(|path| super::planner_paths::normalize_lexically(&root.join(path)));
    dirs.map(|dir| dir.join("Cargo.toml")).collect()
}

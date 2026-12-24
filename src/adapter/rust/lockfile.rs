/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use super::git_source::GitSource;

/// A TOML string without its quotes, of either kind.
fn unquoted(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}

/// Represents a package entry in Cargo.lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoLockPackage {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

impl CargoLockPackage {
    pub(super) fn is_from_git(&self, wanted: &GitSource) -> bool {
        let source = self.source.as_deref().and_then(GitSource::parse);
        source.is_some_and(|source| source.is_same_source(wanted))
    }
}

/// Represents the parsed Cargo.lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoLock {
    pub version: u32,
    pub packages: Vec<CargoLockPackage>,
    /// `[[patch.unused]]`: patches that no package of the graph has taken. Without them Cargo
    /// calls the lock outdated.
    pub unused_patches: Vec<CargoLockPackage>,
}

impl CargoLock {
    /// Parses a standard Cargo.lock string representation.
    pub fn parse(content: &str) -> Result<Self> {
        let mut version = 3u32;
        let mut packages = Vec::new();
        let mut unused_patches = Vec::new();
        let mut cur_pkg: Option<CargoLockPackage> = None;
        let mut is_unused = false;
        let mut in_dependencies = false;

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            if trimmed == "[[package]]" || trimmed == "[[patch.unused]]" {
                if let Some(pkg) = cur_pkg.take() {
                    let list = if is_unused {
                        &mut unused_patches
                    } else {
                        &mut packages
                    };
                    list.push(pkg);
                }
                is_unused = trimmed != "[[package]]";
                cur_pkg = Some(CargoLockPackage {
                    name: String::new(),
                    version: String::new(),
                    source: None,
                    checksum: None,
                    dependencies: Vec::new(),
                });
                in_dependencies = false;
                continue;
            }

            if in_dependencies {
                if trimmed == "]" {
                    in_dependencies = false;
                    continue;
                }
                let dep_token = unquoted(trimmed.trim_matches(','));
                if !dep_token.is_empty() {
                    if let Some(ref mut pkg) = cur_pkg {
                        pkg.dependencies.push(dep_token);
                    }
                }
                continue;
            }

            if let Some((key, val)) = trimmed.split_once('=') {
                let key = key.trim();
                let val = val.trim();

                if key == "version" && cur_pkg.is_none() {
                    version = val.parse().unwrap_or(3);
                } else if let Some(ref mut pkg) = cur_pkg {
                    match key {
                        "name" => pkg.name = unquoted(val),
                        "version" => pkg.version = unquoted(val),
                        "source" => pkg.source = Some(unquoted(val)),
                        "checksum" => pkg.checksum = Some(unquoted(val)),
                        "dependencies" => {
                            if val == "[" {
                                in_dependencies = true;
                            } else if val.starts_with('[') && val.ends_with(']') {
                                let inner = &val[1..val.len() - 1];
                                for item in inner.split(',') {
                                    let d = unquoted(item);
                                    if !d.is_empty() {
                                        pkg.dependencies.push(d);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some(pkg) = cur_pkg.take() {
            let list = if is_unused {
                &mut unused_patches
            } else {
                &mut packages
            };
            list.push(pkg);
        }
        let mut lock = Self {
            version,
            packages,
            unused_patches,
        };
        if version < 4 {
            lock.for_each_source(|source| Some(GitSource::parse_plain(source)?.lock_source()));
        }
        Ok(lock)
    }

    /// Before version 4 the name of a branch stands in a source as it is. In memory it is
    /// always encoded, as in version 4 and in package ids.
    fn for_each_source(&mut self, change: impl Fn(&str) -> Option<String>) {
        let is_plain = |source: &str| source.starts_with("git+") && source.contains('?');
        for package in self.packages.iter_mut().chain(&mut self.unused_patches) {
            if let Some(source) = package.source.as_mut().filter(|source| is_plain(source)) {
                *source = change(source).unwrap_or(std::mem::take(source));
            }
            for entry in &mut package.dependencies {
                let (name, version, source) = super::dependency_check::parse_package_spec(entry);
                let source = source.filter(|source| is_plain(source)).and_then(&change);
                if let (Some(version), Some(source)) = (version, source) {
                    *entry = super::resolve_graph::entries::full(name, version, Some(&source));
                }
            }
        }
    }

    /// Reads and parses a Cargo.lock file from disk.
    pub fn from_file(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read lockfile at {:?}", path))?;
        Self::parse(&content)
    }

    /// Formats the CargoLock into standard TOML format.
    pub fn to_string_formatted(&self) -> String {
        let mut out = String::new();
        // Byte for byte what Cargo writes: its header, packages separated by one blank line.
        out.push_str("# This file is automatically @generated by Cargo.\n");
        out.push_str("# It is not intended for manual editing.\n");
        out.push_str(&format!("version = {}\n", self.version));

        let mut lock = self.clone();
        if self.version < 4 {
            lock.for_each_source(|source| Some(GitSource::parse(source)?.plain_lock_source()));
        }
        lock.packages
            .sort_by(super::resolve_graph::entries::compare);
        let packages = lock.packages.iter().map(|pkg| ("package", pkg));
        let unused = lock.unused_patches.iter().map(|pkg| ("patch.unused", pkg));
        for (table, pkg) in packages.chain(unused) {
            out.push('\n');
            out.push_str(&format!("[[{table}]]\n"));
            out.push_str(&format!("name = \"{}\"\n", pkg.name));
            out.push_str(&format!("version = \"{}\"\n", pkg.version));
            if let Some(ref src) = pkg.source {
                out.push_str(&format!("source = \"{}\"\n", src));
            }
            if let Some(ref cs) = pkg.checksum {
                out.push_str(&format!("checksum = \"{}\"\n", cs));
            }
            if !pkg.dependencies.is_empty() {
                out.push_str("dependencies = [\n");
                for dep in &pkg.dependencies {
                    out.push_str(&format!(" \"{}\",\n", dep));
                }
                out.push_str("]\n");
            }
        }

        out
    }

    /// Writes the formatted lockfile to disk.
    pub fn write_to_file(&self, path: &Path) -> Result<()> {
        let formatted = self.to_string_formatted();
        fs::write(path, formatted)
            .with_context(|| format!("Failed to write lockfile to {:?}", path))?;
        Ok(())
    }

    /// Returns the first package matching the given name.
    pub fn get_package(&self, name: &str) -> Option<&CargoLockPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// Fast-path validation: checks whether the direct dependencies declared in Cargo.toml
    /// exist in this Cargo.lock. Returns true if compatible, false if sync is needed.
    ///
    /// Every kind counts, as in Cargo's resolve: normal, build and dev dependencies, the
    /// `[target.'…'.*]` ones, and in a workspace those of every member, since one lock
    /// serves them all (issue 136: a new `[dev-dependencies]` entry left the lock as it was).
    pub fn validate_manifest_compatibility(&self, manifest_path: &Path) -> Result<bool> {
        if !manifest_path.is_file() {
            return Ok(false);
        }
        // One snapshot for the root and its members, so a member inherits from this root
        // when an inner directory is a workspace too, as Cargo does (issue 296).
        let _scope = super::manifest_snapshot::scope();
        if let Ok(toml) = super::manifest::CargoToml::from_file(manifest_path) {
            // A `[patch]`ed crate is locked with the patch's source (a path or git one), not
            // the registry's: its registry requirements are met by any locked package.
            let patched: HashSet<String> = toml
                .patch
                .values()
                .flat_map(|deps| {
                    deps.iter().map(|(key, dep)| match dep {
                        super::manifest::TomlDependency::Detailed(d) => {
                            d.package_name.clone().unwrap_or_else(|| key.clone())
                        }
                        _ => key.clone(),
                    })
                })
                .collect();
            if !self.manifest_dependencies_locked(&toml, &patched, true)
                || !self.patches_locked(&toml)
            {
                return Ok(false);
            }
            let root_dir = manifest_path.parent().unwrap_or(Path::new("."));
            // A broken member (bad manifest, duplicate name, bad pattern) is an error here:
            // calling the lock stale would hide it behind "--locked: incompatible", or let a
            // resolve without that member overwrite Cargo.lock.
            let mut local = vec![(root_dir.to_path_buf(), toml.clone(), true)];
            for (_, dir) in toml.discover_workspace_members(root_dir)? {
                let member_manifest = dir.join("Cargo.toml");
                if member_manifest == manifest_path {
                    continue;
                }
                let member = super::manifest::CargoToml::from_file(&member_manifest)
                    .with_context(|| format!("workspace member {}", member_manifest.display()))?;
                if !self.manifest_dependencies_locked(&member, &patched, true) {
                    return Ok(false);
                }
                local.push((dir, member, true));
            }
            for patch in toml.patch.values().flat_map(|table| table.values()) {
                let super::manifest::TomlDependency::Detailed(patch) = patch else {
                    continue;
                };
                let Some(path) = &patch.path else {
                    continue;
                };
                let dir = super::planner_paths::normalize_lexically(&root_dir.join(path));
                let Ok(package) = super::manifest::CargoToml::from_file(&dir.join("Cargo.toml"))
                else {
                    continue;
                };
                let name = package.package.as_ref().map(|p| p.name.as_str());
                let is_it = |p: &&CargoLockPackage| p.source.is_none() && Some(&*p.name) == name;
                if self.packages.iter().any(|p| is_it(&p)) {
                    if !self.manifest_dependencies_locked(&package, &patched, false) {
                        return Ok(false);
                    }
                    local.push((dir, package, false));
                } else if let Some(unused) = self.unused_patches.iter().find(is_it) {
                    // In another version it may be the one somebody asks for.
                    let version = package.package.as_ref().and_then(|p| p.version.as_ref());
                    if version.is_some_and(|version| *version != unused.version) {
                        return Ok(false);
                    }
                }
            }
            return Ok(self.path_packages_locked(root_dir, &toml, &patched, local));
        }
        let manifest_content = fs::read_to_string(manifest_path)?;
        let direct_deps = extract_manifest_dependencies(&manifest_content);

        for dep_name in direct_deps {
            if self.get_package(&dep_name).is_none() {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// As Cargo, on every command: somebody who patches a crate means to use the patch.
    pub(super) fn warn_of_unused_patches(&self) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for patch in &self.unused_patches {
                let source = patch.source.as_deref().map(|s| format!(" ({s})"));
                let (name, version) = (&patch.name, &patch.version);
                eprintln!(
                    "warning: patch `{name} v{version}{}` was not used in the crate graph\n\
                     help: check that its version is one that the dependencies ask for; if \
                     Cargo.lock has another version, `mitts update {name}` takes the patch",
                    source.unwrap_or_default()
                );
            }
        });
    }

    /// Whether the locked packages come from the patches of the root manifest: one is new, or
    /// names another commit or repository now. A patch for a package that is not in the lock at
    /// all changes nothing.
    fn patches_locked(&self, toml: &super::manifest::CargoToml) -> bool {
        let patches = toml.patch.values().flatten();
        patches.into_iter().all(|(key, patch)| {
            let super::manifest::TomlDependency::Detailed(patch) = patch else {
                return true;
            };
            let name = patch.package_name.as_ref().unwrap_or(key);
            let wanted = GitSource::of_dependency(patch).filter(|_| patch.path.is_none());
            let is_it = |p: &CargoLockPackage| match &wanted {
                Some(wanted) => p.is_from_git(wanted),
                None => p.source.is_none(),
            };
            let named = |list: &[CargoLockPackage], is_it: &dyn Fn(&CargoLockPackage) -> bool| {
                list.iter().any(|p| p.name == *name && is_it(p))
            };
            !named(&self.packages, &|_| true)
                || named(&self.packages, &is_it)
                || named(&self.unused_patches, &is_it)
        })
    }

    /// Whether every non-path dependency of `toml`, of any kind and for any
    /// target, has a locked package that satisfies it. Dev-dependencies are locked only for
    /// workspace members. Path packages: see `path_packages_locked`.
    pub(super) fn manifest_dependencies_locked(
        &self,
        toml: &super::manifest::CargoToml,
        patched: &HashSet<String>,
        is_member: bool,
    ) -> bool {
        let targets = toml.target.values();
        let all = toml
            .dependencies
            .iter()
            .chain(&toml.build_dependencies)
            .chain(toml.dev_dependencies.iter().filter(|_| is_member))
            .chain(targets.flat_map(|spec| {
                spec.dependencies
                    .iter()
                    .chain(&spec.build_dependencies)
                    .chain(spec.dev_dependencies.iter().filter(|_| is_member))
            }));
        // The package's own lock entry lists every dependency it declares (optional ones
        // too: a member is locked with every feature on). A dependency added to the manifest
        // whose package the lock already holds through another package (arrow, already a
        // dependency of clickhouse-arrow) is missing from that list until the lock is
        // resolved again; without it the crate was never linked.
        let entry = toml.package.as_ref().and_then(|p| {
            self.packages
                .iter()
                .find(|e| e.name == p.name && e.source.is_none())
        });
        for (dep_name, dep_val) in all {
            // A member is locked with every feature on, a package outside the workspace with
            // the features it is used with: there an optional dependency may be missing.
            let optional = matches!(dep_val, super::manifest::TomlDependency::Detailed(d)
                if d.optional == Some(true));
            if optional && !is_member {
                continue;
            }
            if !self.dependency_locked(dep_name, dep_val, patched) {
                return false;
            }
            let listed_as = match dep_val {
                super::manifest::TomlDependency::Simple(_) => Some(dep_name.as_str()),
                // An inherited dependency may be renamed in the workspace table, and a path
                // package is named by its own manifest: both out of sight here.
                super::manifest::TomlDependency::Detailed(d)
                    if d.workspace == Some(true) || d.path.is_some() =>
                {
                    d.package_name.as_deref()
                }
                super::manifest::TomlDependency::Detailed(d) => {
                    Some(d.package_name.as_deref().unwrap_or(dep_name))
                }
            };
            if let (Some(entry), Some(pkg)) = (entry, listed_as) {
                if !entry
                    .dependencies
                    .iter()
                    .any(|d| d.split(' ').next() == Some(pkg))
                {
                    return false;
                }
            }
        }
        true
    }

    fn dependency_locked(
        &self,
        dep_name: &str,
        dep_val: &super::manifest::TomlDependency,
        patched: &HashSet<String>,
    ) -> bool {
        let (pkg_name, requirement) = match dep_val {
            super::manifest::TomlDependency::Simple(req) => (dep_name, Some(req.as_str())),
            super::manifest::TomlDependency::Detailed(d) => {
                if d.path.is_some() {
                    return true;
                }
                if let Some(wanted) = GitSource::of_dependency(d) {
                    let pkg_name = d.package_name.as_deref().unwrap_or(dep_name);
                    let has_name = |p: &&CargoLockPackage| p.name == pkg_name;
                    return self
                        .packages
                        .iter()
                        .filter(has_name)
                        .any(|p| patched.contains(pkg_name) || p.is_from_git(&wanted));
                }
                // `workspace = true` without its own version: the source is in the workspace
                // table, which may name a path; any locked package of that name will do.
                if d.workspace == Some(true) && d.version.is_none() {
                    let pkg_name = d.package_name.as_deref().unwrap_or(dep_name);
                    return self.get_package(pkg_name).is_some();
                }
                (
                    d.package_name.as_deref().unwrap_or(dep_name),
                    d.version.as_deref(),
                )
            }
        };
        // A registry requirement is met by a registry package. A path package of the same
        // name and version is what the lock held before the manifest moved the dependency to
        // the registry (issue 212): Cargo resolves again, and so must Mitts.
        let from_registry = |p: &CargoLockPackage| {
            patched.contains(pkg_name)
                || p.source
                    .as_deref()
                    .is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"))
        };
        let Some(requirement) = requirement else {
            return self
                .packages
                .iter()
                .any(|p| p.name == pkg_name && from_registry(p));
        };
        let Ok(req) = semver::VersionReq::parse(requirement) else {
            return false;
        };
        self.packages.iter().any(|p| {
            p.name == pkg_name
                && from_registry(p)
                && semver::Version::parse(&p.version).is_ok_and(|version| req.matches(&version))
        })
    }

    /// Two-phase dependency resolver:
    /// - Fast-path: reads existing Cargo.lock directly without re-resolution if compatible.
    /// - Sync-path: generates/updates standard Cargo.lock when missing or incompatible,
    ///   caching sparse-index entries under `cache_dir` (the default cache root when `None`).
    pub fn resolve_or_sync(
        manifest_path: &Path,
        offline: bool,
        cache_dir: Option<&Path>,
    ) -> Result<Self> {
        Self::resolve_or_sync_with_mode(manifest_path, offline, false, cache_dir)
    }

    /// Resolves a lockfile while honoring Cargo's locked and offline resolution modes.
    pub fn resolve_or_sync_with_mode(
        manifest_path: &Path,
        offline: bool,
        locked: bool,
        cache_dir: Option<&Path>,
    ) -> Result<Self> {
        let manifest_dir = manifest_path
            .parent()
            .context("Manifest path has no parent directory")?;
        let lock_path = manifest_dir.join("Cargo.lock");

        let mut previous = None;
        if lock_path.is_file() {
            // An unreadable lock is regenerated; a broken manifest is reported.
            if let Ok(lock) = Self::from_file(&lock_path) {
                if lock.validate_manifest_compatibility(manifest_path)? {
                    return Ok(lock);
                }
                previous = Some(lock);
            }
        }

        if locked {
            let mode = if offline { "--frozen" } else { "--locked" };
            bail!("Cargo.lock is missing or incompatible and {mode} was specified");
        }

        // Sync-path: standalone native resolution via crates.io sparse index. An update
        // keeps the versions the old lock pins where they still fit, and its format
        // version, as Cargo does (issue 140: a new dependency bumped unrelated packages and
        // rewrote `version = 4` as 3).
        let mut resolver = super::resolver::NativeResolver::for_cache_dir(cache_dir)?;
        if let Some(previous) = &previous {
            resolver = resolver
                .prefer_locked(previous)
                .keep_git_revisions(previous);
        }
        let mut lock = resolver.resolve_manifest(manifest_path, offline)?;
        if let Some(previous) = &previous {
            lock.version = previous.version;
        }
        let _ = lock.write_to_file(&lock_path);
        Ok(lock)
    }
}

/// Helper function to parse top-level dependency names from Cargo.toml content.
fn extract_manifest_dependencies(content: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let mut in_dep_section = false;

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            let section = line[1..line.len() - 1].trim();
            if let Some(sub) = section
                .strip_prefix("dependencies.")
                .or_else(|| section.strip_prefix("build-dependencies."))
                .or_else(|| section.strip_prefix("dev-dependencies."))
            {
                let dep_name = sub.trim().trim_matches('"');
                if !dep_name.is_empty() {
                    deps.push(dep_name.to_string());
                }
                in_dep_section = false;
                continue;
            }
            in_dep_section = matches!(
                section,
                "dependencies"
                    | "dev-dependencies"
                    | "build-dependencies"
                    | "workspace.dependencies"
            ) || (section.starts_with("target.")
                && (section.ends_with(".dependencies")
                    || section.ends_with(".build-dependencies")
                    || section.ends_with(".dev-dependencies")));
            continue;
        }

        if in_dep_section {
            if let Some((dep_name, _)) = line.split_once('=') {
                let dep_name = dep_name.trim().trim_matches('"');
                if !dep_name.is_empty() {
                    deps.push(dep_name.to_string());
                }
            }
        }
    }

    deps.sort();
    deps.dedup();
    deps
}

#[cfg(test)]
#[path = "lockfile_compat_tests.rs"]
mod compat_tests;

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Git dependencies when there is no lockfile yet. The manifest names a URL and a tag,
//! branch or revision; `git ls-remote` turns that into a commit, the checkout gives the
//! package's own manifest, and its dependencies join the resolution: registry ones through
//! the sparse index, path ones inside the same repository, git ones recursively.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::git_source::{resolve_reference, GitReference, GitSource, GitSourceStore};
use super::lockfile::CargoLockPackage;
use super::manifest::CargoToml;
use super::manifest_models::{TomlDependency, TomlDetailedDep};
use super::registry_config::RegistryConfig;
use super::resolver::member_deps::DepSpec;
use super::resolver::ManifestDirectDep;
use crate::core::cache_root::GIT_DIR;

/// What git dependencies contribute to a lockfile being resolved.
#[derive(Debug, Default)]
pub struct GitResolution {
    /// Packages sourced from git repositories, with their dependency name lists.
    pub packages: Vec<CargoLockPackage>,
    /// Registry requirements those packages declare; the index resolver takes them from here.
    pub registry_deps: Vec<ManifestDirectDep>,
    /// Each package's dependencies with the requirement of every registry one, keyed by
    /// `(name, version, lock source)`. The `dependencies` lists above are bare names; once the
    /// lock holds every package, these give "name version" where a name is shared (one
    /// package can depend on two versions of a crate under two names: slint's `wgpu-29` and
    /// `wgpu-30`, both the crate `wgpu`).
    pub(crate) dep_specs: HashMap<(String, String, String), Vec<DepSpec>>,
}

pub struct GitResolver {
    store: GitSourceStore,
    config: RegistryConfig,
    /// `(lock source, package name)` already collected; also breaks dependency cycles.
    seen: HashSet<(String, String)>,
    /// Commits an existing lock pins, by unpinned lock source (see `with_pins`).
    pins: HashMap<String, String>,
}

impl GitResolver {
    pub fn for_cache_dir(cache_dir: Option<&Path>, config: RegistryConfig) -> Self {
        let root = cache_dir
            .map(|c| c.join(GIT_DIR))
            .unwrap_or_else(GitSourceStore::default_root);
        Self {
            store: GitSourceStore::new(root),
            config,
            seen: HashSet::new(),
            pins: HashMap::new(),
        }
    }

    /// Commits the existing lock pins, keyed by unpinned lock source (`git+<url>?tag=<t>`):
    /// a dependency found there resolves to its pinned commit without asking the remote,
    /// as Cargo keeps a locked git revision (#330).
    pub fn with_pins(mut self, pins: HashMap<String, String>) -> Self {
        self.pins = pins;
        self
    }

    /// Resolves one `git = "..."` dependency and everything it pulls in; returns the package
    /// name the lockfile lists for it.
    pub fn resolve(
        &mut self,
        dep_name: &str,
        dep: &TomlDetailedDep,
        offline: bool,
        out: &mut GitResolution,
    ) -> Result<String> {
        let url = dep
            .git
            .as_deref()
            .ok_or_else(|| anyhow!("{dep_name}: not a git dependency"))?;
        let reference = match (&dep.tag, &dep.branch, &dep.rev) {
            (Some(t), _, _) => GitReference::Tag(t.clone()),
            (_, Some(b), _) => GitReference::Branch(b.clone()),
            (_, _, Some(r)) => GitReference::Rev(r.clone()),
            _ => GitReference::Default,
        };
        let mut src = GitSource {
            url: url.to_string(),
            reference,
            precise: String::new(),
        };
        src.precise = match self.pins.get(&src.unpinned()) {
            Some(pinned) => pinned.clone(),
            None => resolve_reference(&self.store, url, &src.reference, offline)?,
        };
        let checkout = self.store.ensure_checkout(&src, offline)?;
        let pkg_name = dep
            .package_name
            .clone()
            .unwrap_or_else(|| dep_name.to_string());
        let pkg_dir = find_package_dir_by_name(&checkout, &pkg_name).ok_or_else(|| {
            anyhow!(
                "git dependency {}: commit {} has no package named {pkg_name}",
                src.url,
                src.precise
            )
        })?;
        self.collect(&src, &checkout, &pkg_dir, offline, out)
    }

    fn collect(
        &mut self,
        src: &GitSource,
        checkout: &Path,
        pkg_dir: &Path,
        offline: bool,
        out: &mut GitResolution,
    ) -> Result<String> {
        let manifest_path = pkg_dir.join("Cargo.toml");
        let mut toml = CargoToml::from_file(&manifest_path)
            .with_context(|| format!("git dependency {}: {:?}", src.url, manifest_path))?;
        toml.resolve_inherited_workspace_fields(&manifest_path);
        let package = toml
            .package
            .as_ref()
            .ok_or_else(|| anyhow!("{:?} has no [package]", manifest_path))?;
        let name = package.name.clone();
        let version = package
            .version
            .clone()
            .unwrap_or_else(|| "0.0.0".to_string());
        let source = src.lock_source();
        if !self.seen.insert((source.clone(), name.clone())) {
            return Ok(name);
        }

        let mut dep_names = Vec::new();
        let mut specs = Vec::new();
        // (key in the manifest, index in `out.registry_deps`) of this package's registry deps.
        let mut registry_keys: Vec<(String, usize)> = Vec::new();
        let tables = [&toml.dependencies, &toml.build_dependencies]
            .into_iter()
            .chain(
                toml.target
                    .values()
                    .flat_map(|t| [&t.dependencies, &t.build_dependencies]),
            );
        for (dname, dval) in tables.flatten() {
            let listed = match dval {
                TomlDependency::Simple(req) => {
                    registry_keys.push((dname.clone(), out.registry_deps.len()));
                    out.registry_deps
                        .push(ManifestDirectDep::crates_io(dname.clone(), req.clone()));
                    specs.push(DepSpec::registry(dname.clone(), Some(req.clone())));
                    dname.clone()
                }
                TomlDependency::Detailed(d) if d.path.is_some() => {
                    let rel = d.path.as_deref().unwrap_or(".");
                    let dir = normalize(&pkg_dir.join(rel));
                    if !dir.starts_with(normalize(checkout)) {
                        bail!(
                            "git dependency {}: {dname} points outside the repository ({rel})",
                            src.url
                        );
                    }
                    let n = self.collect(src, checkout, &dir, offline, out)?;
                    specs.push(DepSpec::bare(n.clone()));
                    n
                }
                TomlDependency::Detailed(d) if d.git.is_some() => {
                    let n = self.resolve(dname, d, offline, out)?;
                    specs.push(DepSpec::bare(n.clone()));
                    n
                }
                TomlDependency::Detailed(d) => {
                    let pkg = d.package_name.clone().unwrap_or_else(|| dname.clone());
                    registry_keys.push((dname.clone(), out.registry_deps.len()));
                    out.registry_deps.push(ManifestDirectDep {
                        name: pkg.clone(),
                        req: d.version.clone().unwrap_or_else(|| "*".to_string()),
                        source: self
                            .config
                            .lock_source_for_registry(d.registry.as_deref())?,
                        features: d.features.clone().unwrap_or_default(),
                        default_features: d.default_features.unwrap_or(true),
                    });
                    specs.push(DepSpec::registry(pkg.clone(), d.version.clone()));
                    pkg
                }
            };
            dep_names.push(listed);
        }
        // Like a workspace member, a git package enters the lock with every feature on: its
        // `dep/feat` and `dep?/feat` entries turn `feat` on for that registry dependency
        // (slint's winit backend: `softbuffer?/wayland`, which pulls in `wayland-client`).
        // Without them the lock missed packages a default build needs.
        for value in toml.features.values().flatten() {
            let Some((dep, feat)) = value.split_once('/') else {
                continue;
            };
            let dep = dep.trim_end_matches('?');
            for (_, idx) in registry_keys.iter().filter(|(k, _)| k == dep) {
                let features = &mut out.registry_deps[*idx].features;
                if !features.iter().any(|f| f == feat) {
                    features.push(feat.to_string());
                }
            }
        }
        dep_names.sort();
        dep_names.dedup();
        specs.sort();
        specs.dedup();
        out.dep_specs
            .insert((name.clone(), version.clone(), source.clone()), specs);
        out.packages.push(CargoLockPackage {
            name: name.clone(),
            version,
            source: Some(source),
            checksum: None,
            dependencies: dep_names,
        });
        Ok(name)
    }
}

/// The directory of the package called `name` inside a checkout: the root package, a
/// workspace member, or a direct subdirectory / `crates/*` entry.
fn find_package_dir_by_name(checkout: &Path, name: &str) -> Option<PathBuf> {
    let root_manifest = checkout.join("Cargo.toml");
    let root = CargoToml::from_file(&root_manifest).ok();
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
    let mut candidates = Vec::new();
    for sub in std::fs::read_dir(checkout).ok()?.flatten() {
        let p = sub.path();
        if !p.is_dir() || sub.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        candidates.push(p.clone());
        if sub.file_name() == "crates" {
            candidates.extend(
                std::fs::read_dir(&p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        }
    }
    candidates.into_iter().find(|dir| {
        CargoToml::from_file(&dir.join("Cargo.toml"))
            .ok()
            .and_then(|t| t.package)
            .is_some_and(|p| p.name == name)
    })
}

/// Lexical normalisation (`a/b/../c` → `a/c`) without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

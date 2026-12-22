/*
 * Mitts Build — whether Cargo.lock still describes the path packages
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A path package is locked by the name and version in its own manifest, so the manifests
//! have to be read (#381): a `path` dependency added to `Cargo.toml`, a new version of a
//! path package, or a dependency one of them gained all make the lock out of date.

use super::lockfile::{CargoLock, CargoLockPackage};
use super::manifest::{CargoToml, TomlDependency};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A local package: its directory, its manifest, and whether it is a workspace member.
pub(super) type LocalPackage = (PathBuf, CargoToml, bool);

impl CargoLock {
    /// The locked local package of this manifest. A manifest without a version matches any.
    fn local_entry(&self, toml: &CargoToml) -> Option<&CargoLockPackage> {
        let package = toml.package.as_ref()?;
        self.packages.iter().find(|entry| {
            entry.source.is_none()
                && entry.name == package.name
                && package
                    .version
                    .as_ref()
                    .is_none_or(|version| *version == entry.version)
        })
    }

    /// Whether the lock holds the `local` packages and every path package they reach, each
    /// with the version its manifest has now and with the dependencies it declares.
    pub(super) fn path_packages_locked(
        &self,
        root_dir: &Path,
        root: &CargoToml,
        patched: &HashSet<String>,
        mut local: Vec<LocalPackage>,
    ) -> bool {
        let real = |dir: &Path| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        let mut seen: HashSet<PathBuf> = local.iter().map(|(dir, _, _)| real(dir)).collect();
        while let Some((dir, toml, is_member)) = local.pop() {
            if toml.package.is_none() {
                continue; // a virtual workspace root
            }
            let Some(entry) = self.local_entry(&toml) else {
                return false;
            };
            for dep in declared(&toml, is_member) {
                let TomlDependency::Detailed(dep) = dep else {
                    continue;
                };
                // The optional dependencies of a package outside the workspace are locked
                // only when a feature turns them on.
                let (Some(path), true) = (&dep.path, is_member || dep.optional != Some(true))
                else {
                    continue;
                };
                let dep_dir = super::planner_paths::normalize_lexically(&dir.join(path));
                // A path that holds no package is reported by the build, with its name.
                let Ok(dep_toml) = CargoToml::from_file(&dep_dir.join("Cargo.toml")) else {
                    continue;
                };
                let Some(package) = &dep_toml.package else {
                    continue;
                };
                let listed = entry
                    .dependencies
                    .iter()
                    .any(|spec| spec.split(' ').next() == Some(package.name.as_str()));
                if !listed || self.local_entry(&dep_toml).is_none() {
                    return false;
                }
                if !seen.insert(real(&dep_dir)) {
                    continue;
                }
                let dep_is_member = is_member
                    && root.workspace.as_ref().is_some_and(|ws| {
                        super::workspace_glob::path_dependency_is_member(
                            root_dir,
                            &ws.exclude,
                            &ws.members,
                            &dep_dir,
                        )
                    });
                if !self.manifest_dependencies_locked(&dep_toml, patched, dep_is_member) {
                    return false;
                }
                local.push((dep_dir, dep_toml, dep_is_member));
            }
        }
        true
    }
}

/// The dependencies of every kind and target; dev-dependencies count for members only.
pub(super) fn declared(
    toml: &CargoToml,
    is_member: bool,
) -> impl Iterator<Item = &TomlDependency> + '_ {
    let targets = toml.target.values().flat_map(move |spec| {
        let dev = is_member.then_some(&spec.dev_dependencies);
        spec.dependencies
            .values()
            .chain(spec.build_dependencies.values())
            .chain(dev.into_iter().flat_map(|deps| deps.values()))
    });
    let dev = is_member.then_some(&toml.dev_dependencies);
    toml.dependencies
        .values()
        .chain(toml.build_dependencies.values())
        .chain(dev.into_iter().flat_map(|deps| deps.values()))
        .chain(targets)
}

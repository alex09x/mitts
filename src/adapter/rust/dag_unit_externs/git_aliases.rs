// Mitts Build — Git and patched registry aliases
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{
    git_source::GitSource,
    manifest::{CargoToml, TomlDependency, TomlDetailedDep},
    patch_resolve::PatchSet,
    registry_config::RegistryConfig,
    types::PlannedCompilationUnit,
};

/// `source` is that of a package id, without `git+`.
pub(super) fn matches_git(d: &TomlDetailedDep, source: &str) -> bool {
    let source = GitSource::parse_unpinned(&format!("git+{source}"));
    let declared = GitSource::of_dependency(d);
    declared.is_some_and(|git| source.is_some_and(|source| git.is_same_source(&source)))
}

fn patches(unit: &PlannedCompilationUnit) -> Option<(RegistryConfig, PatchSet)> {
    let root = unit.workspace_root.as_ref()?;
    let manifest = CargoToml::from_file(&root.join("Cargo.toml")).ok()?;
    let registries = RegistryConfig::load(root).ok()?;
    let patches = PatchSet::from_manifest(&manifest, root, &registries).ok()?;
    Some((registries, patches))
}

pub(super) fn matching(
    unit: &PlannedCompilationUnit,
    toml: &CargoToml,
    package: &str,
    version: Option<&str>,
    source: &str,
) -> Vec<String> {
    let patch_set = std::cell::OnceCell::new();
    let mut names = Vec::new();
    let tables = [
        &toml.dependencies,
        &toml.build_dependencies,
        &toml.dev_dependencies,
    ]
    .into_iter()
    .chain(
        toml.target
            .values()
            .flat_map(|s| [&s.dependencies, &s.build_dependencies, &s.dev_dependencies]),
    );
    for (alias, dep) in tables.flatten() {
        let TomlDependency::Detailed(d) = dep else {
            continue;
        };
        if d.package_name.as_deref() != Some(package) || d.path.is_some() {
            continue;
        }
        if let (Some(req), Some(v)) = (&d.version, version) {
            if !semver::VersionReq::parse(req)
                .is_ok_and(|r| semver::Version::parse(v).is_ok_and(|v| r.matches(&v)))
            {
                continue;
            }
        }
        let resolved = if d.git.is_some() {
            d
        } else {
            let Some((registries, patches)) = patch_set.get_or_init(|| patches(unit)) else {
                continue;
            };
            let Ok(index) = registries.lock_source_for_registry(d.registry.as_deref()) else {
                continue;
            };
            let Some((_, patch)) = patches.get(&index, package) else {
                continue;
            };
            patch
        };
        if matches_git(resolved, source) && !names.contains(alias) {
            names.push(alias.clone())
        }
    }
    names
}

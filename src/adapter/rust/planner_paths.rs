/*
 * Mitts Build — path dependency discovery
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::manifest::CargoToml;
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Removes `.` and resolves `..` against the preceding component without touching the
/// filesystem (symbolic links are kept as written), as Cargo does for path dependencies.
pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if can_pop {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// The values of a map in key order.
fn sorted_values<V>(map: &HashMap<String, V>) -> Vec<&V> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries.into_iter().map(|(_, v)| v).collect()
}

pub(super) fn discover_path_dependencies(
    project_dir: &Path,
    root_toml: &CargoToml,
    workspace_manifests: &HashMap<String, (PathBuf, CargoToml)>,
) -> Result<PathPackages> {
    let mut path_dependencies: HashMap<String, Vec<(PathBuf, CargoToml)>> = HashMap::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scan_deps = |base_dir: &Path,
                         deps: &HashMap<String, super::manifest::TomlDependency>,
                         pending: &mut VecDeque<(PathBuf, CargoToml)>|
     -> Result<()> {
        // Sorted: which spelling of a directory is met first must not depend on map order.
        let mut sorted: Vec<_> = deps.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (dep_name, dep_val) in sorted {
            if let super::manifest::TomlDependency::Detailed(ref d) = dep_val {
                if let Some(ref rel_p) = d.path {
                    // The same package is reached through different `path = "../.."` spellings
                    // from different dependents. Unit sources and keys are derived from this
                    // directory, so it must not depend on which dependent was scanned first.
                    let dep_dir = normalize_lexically(&base_dir.join(rel_p));
                    let canon = dep_dir.canonicalize().unwrap_or_else(|_| dep_dir.clone());
                    if !seen_dirs.insert(canon) {
                        continue;
                    }
                    let dep_manifest = dep_dir.join("Cargo.toml");
                    let dep_toml = CargoToml::from_file(&dep_manifest)
                        .with_context(|| format!("failed to read `{}`", dep_manifest.display()))?;
                    let name = dep_toml
                        .package
                        .as_ref()
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| dep_name.clone());
                    path_dependencies
                        .entry(name)
                        .or_default()
                        .push((dep_dir.clone(), dep_toml.clone()));
                    pending.push_back((dep_dir, dep_toml));
                }
            }
        }
        Ok(())
    };
    let mut pending: VecDeque<(PathBuf, CargoToml)> = VecDeque::new();
    if let Some(ref ws) = root_toml.workspace {
        scan_deps(project_dir, &ws.dependencies, &mut pending)?;
    }
    let mut members: Vec<_> = workspace_manifests.iter().collect();
    members.sort_by(|a, b| a.0.cmp(b.0));
    let tomls_to_scan: Vec<(&Path, &CargoToml)> = std::iter::once((project_dir, root_toml))
        .chain(members.into_iter().map(|(_, (p, t))| (p.as_path(), t)))
        .collect();
    // Lockfiles include workspace dev-dependencies even for builds that do not use them.
    for (base, toml) in tomls_to_scan {
        scan_deps(base, &toml.dependencies, &mut pending)?;
        scan_deps(base, &toml.build_dependencies, &mut pending)?;
        scan_deps(base, &toml.dev_dependencies, &mut pending)?;
        for t in sorted_values(&toml.target) {
            scan_deps(base, &t.dependencies, &mut pending)?;
            scan_deps(base, &t.build_dependencies, &mut pending)?;
            scan_deps(base, &t.dev_dependencies, &mut pending)?;
        }
    }
    // What the members reach first: those packages can be members. The ones the workspace
    // excludes, `[patch]` path packages and what only those reach are path packages but never
    // members, as in Cargo.
    let root = project_dir
        .canonicalize()
        .unwrap_or_else(|_| project_dir.to_path_buf());
    let is_excluded = |dir: &Path| {
        let workspace = root_toml.workspace.as_ref();
        workspace
            .zip(dir.strip_prefix(&root).ok())
            .is_some_and(|(ws, rel)| super::workspace_glob::excluded(&ws.exclude, &ws.members, rel))
    };
    let mut member_reachable: HashSet<PathBuf> = HashSet::new();
    let mut never_members: VecDeque<(PathBuf, CargoToml)> = VecDeque::new();
    for can_be_members in [true, false] {
        if !can_be_members {
            pending.append(&mut never_members);
            for table in sorted_values(&root_toml.patch) {
                scan_deps(project_dir, table, &mut pending)?;
            }
        }
        while let Some((dir, toml)) = pending.pop_front() {
            if can_be_members {
                let canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
                if is_excluded(&canon) {
                    never_members.push_back((dir, toml));
                    continue;
                }
                member_reachable.insert(canon);
            }
            scan_deps(&dir, &toml.dependencies, &mut pending)?;
            scan_deps(&dir, &toml.build_dependencies, &mut pending)?;
            for t in sorted_values(&toml.target) {
                scan_deps(&dir, &t.dependencies, &mut pending)?;
                scan_deps(&dir, &t.build_dependencies, &mut pending)?;
            }
        }
    }
    Ok(PathPackages {
        by_name: path_dependencies,
        member_reachable,
    })
}

/// Every path package of the project, and the canonical directories of those the workspace
/// members reach without `[patch]`.
pub(super) struct PathPackages {
    pub by_name: HashMap<String, Vec<(PathBuf, CargoToml)>>,
    pub member_reachable: HashSet<PathBuf>,
}

/// Account for local packages before matching explicit package IDs against the lock.
pub(super) fn complete_lock(
    lockfile: &mut super::lockfile::CargoLock,
    path_dependencies: &HashMap<String, Vec<(PathBuf, CargoToml)>>,
    workspace_manifests: &HashMap<String, (PathBuf, CargoToml)>,
) {
    use super::lockfile::CargoLockPackage;

    // Ensure all path dependencies and workspace packages exist in the lockfile
    let mut sorted_path_deps: Vec<_> = path_dependencies
        .iter()
        .flat_map(|(n, v)| v.iter().map(move |(p, t)| (n, p, t)))
        .collect();
    sorted_path_deps.sort_by_key(|(name, _, toml)| {
        (
            name.to_string(),
            toml.package
                .as_ref()
                .and_then(|p| p.version.clone())
                .unwrap_or_default(),
        )
    });
    for (name, _path, dep_toml) in sorted_path_deps {
        let is_it = |p: &CargoLockPackage| p.name == *name && p.source.is_none();
        if lockfile.unused_patches.iter().any(is_it) {
            continue;
        }
        let ver = dep_toml
            .package
            .as_ref()
            .and_then(|p| p.version.clone())
            .unwrap_or_else(|| "0.0.0".to_string());
        if lockfile
            .packages
            .iter()
            .any(|p| &p.name == name && p.source.is_none() && p.version == ver)
        {
            continue;
        }
        let local_count = lockfile
            .packages
            .iter()
            .filter(|p| &p.name == name && p.source.is_none())
            .count();
        if local_count == 1 {
            if let Some(existing) = lockfile
                .packages
                .iter_mut()
                .find(|p| &p.name == name && p.source.is_none())
            {
                existing.version = ver;
            }
        } else {
            let mut deps: Vec<String> = dep_toml.dependencies.keys().cloned().collect();
            deps.sort();
            lockfile.packages.push(CargoLockPackage {
                name: name.clone(),
                version: ver,
                source: None,
                checksum: None,
                dependencies: deps,
            });
        }
    }

    let mut sorted_ws_manifests: Vec<_> = workspace_manifests.iter().collect();
    sorted_ws_manifests.sort_by_key(|(name, _)| *name);
    for (name, (_dir, manifest)) in sorted_ws_manifests {
        let ver = manifest
            .package
            .as_ref()
            .and_then(|p| p.version.clone())
            .unwrap_or_else(|| "0.0.0".to_string());
        if lockfile
            .packages
            .iter()
            .any(|p| &p.name == name && p.source.is_none() && p.version == ver)
        {
            continue;
        }
        let local_count = lockfile
            .packages
            .iter()
            .filter(|p| &p.name == name && p.source.is_none())
            .count();
        if local_count == 1 {
            if let Some(existing) = lockfile
                .packages
                .iter_mut()
                .find(|p| &p.name == name && p.source.is_none())
            {
                existing.version = ver;
            }
        } else {
            let mut deps = Vec::new();
            let mut all_deps: Vec<(&String, &super::manifest::TomlDependency)> =
                manifest.dependencies.iter().collect();
            for t in manifest.target.values() {
                all_deps.extend(&t.dependencies);
            }
            for (dep_name, dep_val) in all_deps {
                let real_name = match dep_val {
                    super::manifest::TomlDependency::Detailed(d) => {
                        d.package_name.as_deref().unwrap_or(dep_name.as_str())
                    }
                    _ => dep_name.as_str(),
                };
                if let Some(target) = lockfile.packages.iter().find(|p| p.name == real_name) {
                    deps.push(target.name.clone());
                } else if path_dependencies.contains_key(real_name) {
                    deps.push(real_name.to_string());
                }
            }
            deps.sort();
            deps.dedup();
            lockfile.packages.push(CargoLockPackage {
                name: name.clone(),
                version: ver,
                source: None,
                checksum: None,
                dependencies: deps,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_lexically;
    use std::path::{Path, PathBuf};

    #[test]
    fn parent_components_are_resolved_without_the_filesystem() {
        for (input, expected) in [
            ("/ws/crates/a/macros/../../b/logic", "/ws/crates/b/logic"),
            ("/ws/crates/a/./../b", "/ws/crates/b"),
            ("crates/a/../b", "crates/b"),
            ("../shared/../other", "../other"),
            ("a/..", "."),
            ("/../x", "/x"),
        ] {
            assert_eq!(
                normalize_lexically(Path::new(input)),
                PathBuf::from(expected),
                "{input}"
            );
        }
    }
}

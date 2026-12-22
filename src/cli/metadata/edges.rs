/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The edges of the graph in `mitts metadata`: which declarations of a package lead to a
//! resolved dependency, and of what kind they are.

use super::super::metadata_deps::platform;
use super::super::metadata_inherit::Patches;
use crate::adapter::rust::manifest::{CargoToml, TomlDependency};
use crate::adapter::rust::registry_config::RegistryConfig;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Whether a non-path declaration is the one a resolved package (`source`: its lock source,
/// `None` for a path package) came from (path declarations are matched by directory in
/// `declaration_edges`): a git one the same
/// repository at the same reference (`?branch=`, `?tag=`, `?rev=` or none); a registry one
/// the exact index its registry name (crates.io when unnamed) stands for in `registries`.
fn same_source(dep: &TomlDependency, source: Option<&str>, registries: &RegistryConfig) -> bool {
    let detail = match dep {
        TomlDependency::Simple(_) => None,
        TomlDependency::Detailed(d) => Some(d),
    };
    let trim = |url: &str| {
        url.trim_end_matches('/')
            .trim_end_matches(".git")
            .to_string()
    };
    match (detail, source) {
        (Some(d), Some(s)) if d.git.is_some() => {
            let Some(rest) = s.strip_prefix("git+") else {
                return false;
            };
            let rest = rest.split('#').next().unwrap_or(rest);
            let (base, query) = rest.split_once('?').unwrap_or((rest, ""));
            let wanted = match (&d.branch, &d.tag, &d.rev) {
                (Some(b), _, _) => format!("branch={b}"),
                (_, Some(t), _) => format!("tag={t}"),
                (_, _, Some(r)) => format!("rev={r}"),
                _ => String::new(),
            };
            trim(base) == trim(d.git.as_deref().unwrap_or_default()) && query == wanted
        }
        (_, Some(s)) => {
            let registry = detail.and_then(|d| d.registry.as_deref());
            registries
                .lock_source_for_registry(registry)
                .is_ok_and(|expected| expected == s)
        }
        (_, None) => false,
    }
}

/// Whether the declaration under `key` is part of the build of a package with `features`
/// enabled: a required one always; an optional one when a feature enables it (its implicit
/// feature `key`, `dep:key`, or a non-weak `key/feature`), as Cargo activates it.
fn declaration_active(
    manifest: &CargoToml,
    key: &str,
    dep: &TomlDependency,
    features: &BTreeSet<String>,
) -> bool {
    let optional = matches!(dep, TomlDependency::Detailed(d) if d.optional == Some(true));
    if !optional {
        return true;
    }
    let explicit = format!("dep:{key}");
    let through = format!("{key}/");
    let named_explicitly = manifest.features.values().flatten().any(|v| *v == explicit);
    // Without `dep:key` anywhere the dependency has an implicit feature of its own name.
    if !named_explicitly && features.contains(key) {
        return true;
    }
    features.iter().any(|f| {
        manifest
            .features
            .get(f)
            .into_iter()
            .flatten()
            .any(|v| *v == explicit || v.starts_with(&through))
    })
}

/// The resolved package a dependency edge goes to, as declarations are matched against it.
pub(super) struct EdgeTarget<'a> {
    pub name: &'a str,
    pub version: &'a str,
    /// Its lock source; `None` for a path package.
    pub source: Option<&'a str>,
    /// Its package directory (a path declaration must point there).
    pub dir: &'a Path,
    /// Its library's crate name: the extern name of an unrenamed declaration.
    pub lib_name: &'a str,
}

/// Whether two package directories are the same one (symlinks and `..` resolved where the
/// file system allows, else compared as written).
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The edges from `manifest`'s package (in `parent_dir`, built with `features`) to
/// `child`: one per extern crate name (the manifest key of a renamed declaration, else the
/// child's library name), each with the kinds, among the `active` ones, of the declarations
/// under that name that are part of the build, come from the child's source and whose
/// requirement admits its version.
///
/// `manifest` is normalized (`workspace = true` resolved, see `metadata_inherit`); a
/// registry declaration also matches the package a workspace `[patch]` puts in its place.
pub(super) fn declaration_edges(
    manifest: &CargoToml,
    parent_dir: &Path,
    patches: &Patches,
    features: &BTreeSet<String>,
    registries: &RegistryConfig,
    child: &EdgeTarget<'_>,
    active: &[String],
) -> Vec<(String, Vec<String>)> {
    let (package, version, source) = (child.name, child.version, child.source);
    // (table, kind, target)
    type Table<'a> = (
        &'a HashMap<String, TomlDependency>,
        Option<&'a str>,
        Option<&'a str>,
    );
    let mut tables: Vec<Table<'_>> = vec![
        (&manifest.dependencies, None, None),
        (&manifest.build_dependencies, Some("build"), None),
        (&manifest.dev_dependencies, Some("dev"), None),
    ];
    for (target, spec) in &manifest.target {
        tables.extend([
            (&spec.dependencies, None, Some(target.as_str())),
            (
                &spec.build_dependencies,
                Some("build"),
                Some(target.as_str()),
            ),
            (&spec.dev_dependencies, Some("dev"), Some(target.as_str())),
        ]);
    }
    let parsed = semver::Version::parse(version).ok();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (table, kind, target) in tables {
        for (key, dep) in table {
            let (real, req) = match dep {
                TomlDependency::Simple(req) => (key.as_str(), Some(req.as_str())),
                TomlDependency::Detailed(d) => (
                    d.package_name.as_deref().unwrap_or(key),
                    d.version.as_deref(),
                ),
            };
            let from = |dep: &TomlDependency, base: &Path| match dep {
                TomlDependency::Detailed(d) if d.path.is_some() && d.git.is_none() => {
                    source.is_none()
                        && same_dir(&base.join(d.path.as_deref().unwrap_or(".")), child.dir)
                }
                _ => same_source(dep, source, registries),
            };
            // A registry declaration whose package a workspace `[patch]` replaces: the edge
            // goes to the patched package.
            let registry_declared = match dep {
                TomlDependency::Simple(_) => Some(None),
                TomlDependency::Detailed(d) if d.path.is_none() && d.git.is_none() => {
                    Some(d.registry.as_deref())
                }
                _ => None,
            };
            let from_child = from(dep, parent_dir)
                || registry_declared.is_some_and(|registry| {
                    patches
                        .replacing(registry, real, registries)
                        .is_some_and(|(patch, root)| from(patch, root))
                });
            if real != package || !from_child || !declaration_active(manifest, key, dep, features) {
                continue;
            }
            // Renamed: the manifest key is the extern name; otherwise the library's name.
            let extern_name = if real != key.as_str() {
                key.replace('-', "_")
            } else {
                child.lib_name.to_string()
            };
            let admits = match (req.map(semver::VersionReq::parse), &parsed) {
                (Some(Ok(r)), Some(v)) => r.matches(v),
                _ => true,
            };
            let target = target.map(platform);
            let kind_json = json!({"kind": kind, "target": target}).to_string();
            if admits && active.contains(&kind_json) {
                edges.entry(extern_name).or_default().insert(kind_json);
            }
        }
    }
    if edges.is_empty() {
        return vec![(child.lib_name.to_string(), active.to_vec())];
    }
    edges
        .into_iter()
        .map(|(name, kinds)| (name, kinds.into_iter().collect()))
        .collect()
}

/// The kinds of an edge, from the declarations of `child_name` that are active on the
/// plan's platform (`target`, else the host): a Windows-only build dependency is not a
/// build edge of a Linux graph.
pub(super) fn dependency_kinds(
    manifest: &CargoToml,
    child_name: &str,
    target: Option<&str>,
    start_dir: &Path,
    all_platforms: bool,
    is_member: bool,
) -> Vec<String> {
    let mut active = manifest.clone();
    // Only the tests of a member are ever built.
    if !is_member {
        active.dev_dependencies.clear();
        for spec in active.target.values_mut() {
            spec.dev_dependencies.clear();
        }
    }
    if !all_platforms {
        active.target.retain(|spec, _| {
            !crate::adapter::rust::target_filter::is_target_cfg_incompatible_with_target(
                spec, false, target, start_dir,
            )
            .unwrap_or(false)
        });
    }
    let manifest = &active;
    let mut kinds = BTreeSet::new();
    collect_dependency_kinds(&mut kinds, &manifest.dependencies, child_name, None, None);
    collect_dependency_kinds(
        &mut kinds,
        &manifest.build_dependencies,
        child_name,
        Some("build"),
        None,
    );
    collect_dependency_kinds(
        &mut kinds,
        &manifest.dev_dependencies,
        child_name,
        Some("dev"),
        None,
    );
    for (target, spec) in &manifest.target {
        collect_dependency_kinds(
            &mut kinds,
            &spec.dependencies,
            child_name,
            None,
            Some(target),
        );
        collect_dependency_kinds(
            &mut kinds,
            &spec.build_dependencies,
            child_name,
            Some("build"),
            Some(target),
        );
        collect_dependency_kinds(
            &mut kinds,
            &spec.dev_dependencies,
            child_name,
            Some("dev"),
            Some(target),
        );
    }
    if kinds.is_empty() {
        kinds.insert(json!({"kind": null, "target": null}).to_string());
    }
    kinds.into_iter().collect()
}

fn collect_dependency_kinds(
    output: &mut BTreeSet<String>,
    dependencies: &HashMap<String, TomlDependency>,
    child_name: &str,
    kind: Option<&str>,
    target: Option<&str>,
) {
    for (alias, dependency) in dependencies {
        let real_name = match dependency {
            TomlDependency::Simple(_) => alias.as_str(),
            TomlDependency::Detailed(details) => details.package_name.as_deref().unwrap_or(alias),
        };
        if real_name == child_name {
            let target = target.map(platform);
            output.insert(json!({"kind": kind, "target": target}).to_string());
        }
    }
}

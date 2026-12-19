/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::manifest::{CargoToml, TomlDependency};
mod build_only;
mod git_aliases;

use super::types::PlannedCompilationUnit;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Snapshot just the dependency paths before evaluating cfgs or reading manifests.
pub(super) fn snapshot(
    unit: &PlannedCompilationUnit,
    completed: &std::sync::Mutex<HashMap<String, PathBuf>>,
) -> HashMap<String, PathBuf> {
    let guard = completed.lock().unwrap();
    let mut paths = HashMap::new();
    for id in &unit.dependencies {
        if let Some(path) = guard.get(id) {
            paths.insert(id.clone(), path.clone());
        } else {
            let fallback = id
                .strip_suffix(":host")
                .map(String::from)
                .unwrap_or_else(|| format!("{id}:host"));
            if let Some(path) = guard.get(&fallback) {
                paths.insert(fallback, path.clone());
            }
        }
    }
    paths
}

/// Resolves the `--extern` dependencies and aliases for a planned compilation unit.
pub fn resolve_extern_crates(
    unit: &PlannedCompilationUnit,
    completed: &HashMap<String, PathBuf>,
) -> Vec<(String, PathBuf)> {
    resolve_extern_crates_with_target(unit, completed, unit.for_host)
}

/// Resolves the `--extern` dependencies specifically for a build script (always for host).
///
/// Only the package's `[build-dependencies]` (including target-specific ones) reach a
/// build script, as in Cargo. Regular and dev dependencies are compiled for the
/// package's own targets; letting them into the script's link line and cache key made
/// every script's key depend on the bytes of unrelated artifacts, which re-ran scripts
/// after each cache restore and hashed every dependency rlib on every build.
pub fn resolve_extern_crates_for_build_script(
    unit: &PlannedCompilationUnit,
    completed: &HashMap<String, PathBuf>,
) -> Vec<(String, PathBuf)> {
    build_script_externs(unit, completed, None)
}

pub(super) fn build_script_externs(
    unit: &PlannedCompilationUnit,
    completed: &HashMap<String, PathBuf>,
    target: Option<&str>,
) -> Vec<(String, PathBuf)> {
    let pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let mut build_dep_names: HashSet<String> = HashSet::new();
    let build_dep_tables = std::iter::once(&pkg_toml.build_dependencies).chain(
        pkg_toml
            .target
            .values()
            .map(|spec| &spec.build_dependencies),
    );
    for (dep_name, dep) in build_dep_tables.flatten() {
        build_dep_names.insert(dep_name.replace('-', "_"));
        if let TomlDependency::Detailed(d) = dep {
            if let Some(real) = &d.package_name {
                build_dep_names.insert(real.replace('-', "_"));
            }
        }
    }
    if build_dep_names.is_empty() {
        return Vec::new();
    }
    resolve_for_platform(unit, completed, true, target, true)
        .into_iter()
        .filter(|(name, _)| build_dep_names.contains(name))
        .collect()
}

pub fn resolve_extern_crates_with_target(
    unit: &PlannedCompilationUnit,
    completed: &HashMap<String, PathBuf>,
    for_host: bool,
) -> Vec<(String, PathBuf)> {
    resolve_for_platform(unit, completed, for_host, None, false)
}

pub(crate) fn resolve_for_platform(
    unit: &PlannedCompilationUnit,
    completed: &HashMap<String, PathBuf>,
    for_host: bool,
    target: Option<&str>,
    build_script: bool,
) -> Vec<(String, PathBuf)> {
    let mut pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    if !pkg_toml.target.is_empty() {
        let start = unit
            .workspace_root
            .as_deref()
            .unwrap_or(std::path::Path::new("."));
        pkg_toml.target.retain(|spec, _| {
            !super::target_filter::is_target_cfg_incompatible_with_target(
                spec, for_host, target, start,
            )
            .unwrap_or(false)
        });
    }
    if build_script {
        pkg_toml.dependencies.clear();
        pkg_toml.dev_dependencies.clear();
        for spec in pkg_toml.target.values_mut() {
            spec.dependencies.clear();
            spec.dev_dependencies.clear();
        }
    } else {
        pkg_toml.build_dependencies.clear();
        for spec in pkg_toml.target.values_mut() {
            spec.build_dependencies.clear();
        }
    }
    let aliases = pkg_toml.dependency_aliases();
    let linked = build_only::linked_packages(&pkg_toml);

    let mut extern_crates = Vec::new();
    // `-Z build-std`: the standard library's roots reach the project's units as
    // `--extern noprelude:<crate>` (Cargo's `attach_std_deps`), not through its manifest.
    let mut std_externs: Vec<(String, PathBuf)> = Vec::new();

    let mut sorted_deps = unit.dependencies.clone();
    sorted_deps.sort_by_key(|dep_id| {
        let is_host_dep = dep_id.ends_with(":host");
        if for_host {
            if is_host_dep {
                0
            } else {
                1
            }
        } else {
            if !is_host_dep {
                0
            } else {
                1
            }
        }
    });

    for dep_id in &sorted_deps {
        if !unit.is_std && PlannedCompilationUnit::is_std_id(dep_id) {
            if let Some(path) = completed.get(dep_id) {
                let name = dep_id.rsplit(':').next().unwrap_or_default();
                std_externs.push((format!("noprelude:{name}"), path.clone()));
            }
            continue;
        }
        let fallback_id = if dep_id.ends_with(":host") {
            dep_id.strip_suffix(":host").map(|s| s.to_string())
        } else {
            Some(format!("{}:host", dep_id))
        };
        if let Some(artifact_path) = completed
            .get(dep_id)
            .or_else(|| fallback_id.as_ref().and_then(|f| completed.get(f)))
        {
            let clean_dep_id = dep_id.strip_suffix(":host").unwrap_or(dep_id);
            let dep_pkg = clean_dep_id.split("::").next().unwrap_or(clean_dep_id);
            let pkg_name_only = dep_pkg.split('@').next().unwrap_or(dep_pkg);
            let dep_version = dep_pkg
                .split('@')
                .nth(1)
                .map(|v| v.split_whitespace().next().unwrap_or(v));
            let dep_source = super::features::parse_package_id_source(dep_pkg);
            let dep_crate = if clean_dep_id.contains(':') {
                clean_dep_id.rsplit(':').next().unwrap_or(pkg_name_only)
            } else {
                pkg_name_only
            };
            let dep_crate = dep_crate.split('@').next().unwrap_or(dep_crate);

            let norm_pkg = pkg_name_only.replace('-', "_");
            let mut matched_aliases = Vec::new();
            let mut path_has_own_alias = false;

            // The package's own library (a bin or test linking its lib) is reached under
            // the package name, never through a dependency alias: a renamed dependency on
            // an older version of the same package (`foo_old = { package = "foo", … }`)
            // must not capture it.
            // A unit planned without a package id (test fixtures) falls back to name and
            // version; a same-named package of another version is still not its own.
            let is_own_lib = dep_pkg == unit.package_id
                || (unit.package_id.is_empty()
                    && pkg_name_only == unit.package_name
                    && dep_version.is_none_or(|v| v == unit.version));
            if !is_own_lib
                && build_only::is_build_script_only(
                    dep_id,
                    unit.for_host,
                    build_script,
                    &norm_pkg,
                    &linked,
                )
            {
                continue;
            }

            if is_own_lib {
                // handled below without alias matching
            } else if let Some(source) =
                dep_source.and_then(|s| s.strip_prefix("git+")).filter(|_| {
                    aliases
                        .real_to_aliases
                        .get(pkg_name_only)
                        .is_some_and(|list| {
                            list.len() > 1
                                || pkg_toml.has_direct_dep_named(pkg_name_only, dep_version)
                        })
                })
            {
                matched_aliases =
                    git_aliases::matching(unit, &pkg_toml, pkg_name_only, dep_version, source);
            } else if let Some(alias_list) = aliases
                .real_to_aliases
                .get(pkg_name_only)
                .or_else(|| aliases.real_to_aliases.get(&norm_pkg))
            {
                let find_dep = |a: &str| {
                    pkg_toml
                        .dependencies
                        .get(a)
                        .or_else(|| pkg_toml.build_dependencies.get(a))
                        .or_else(|| pkg_toml.dev_dependencies.get(a))
                        .or_else(|| {
                            pkg_toml.target.values().find_map(|t| {
                                t.dependencies
                                    .get(a)
                                    .or_else(|| t.build_dependencies.get(a))
                                    .or_else(|| t.dev_dependencies.get(a))
                            })
                        })
                };
                let is_path = |a: &str| matches!(find_dep(a),Some(TomlDependency::Detailed(d)) if d.path.is_some());
                let direct_path = is_path(pkg_name_only);
                for (alias, ver_req) in alias_list {
                    let ver_matches = match (ver_req, dep_version) {
                        (Some(req_str), Some(ver_str)) => {
                            if let (Ok(req), Ok(ver)) = (
                                semver::VersionReq::parse(req_str),
                                semver::Version::parse(ver_str),
                            ) {
                                req.matches(&ver)
                            } else {
                                ver_str.starts_with(req_str) || req_str == ver_str
                            }
                        }
                        _ => true,
                    };
                    let src_matches = if alias_list.len() > 1
                        || pkg_toml.has_direct_dep_named(pkg_name_only, dep_version)
                    {
                        match (dep_source, find_dep(alias)) {
                            (None, Some(super::manifest::TomlDependency::Detailed(d))) => {
                                d.path.is_some()
                                    || (!direct_path
                                        && !alias_list.iter().any(|(oa, _)| is_path(oa)))
                            }
                            (Some(src), Some(super::manifest::TomlDependency::Detailed(d))) => {
                                if d.path.is_some() {
                                    false
                                } else if d.git.is_some() {
                                    src.starts_with("git+")
                                } else {
                                    src.starts_with("registry+") || src.starts_with("sparse+")
                                }
                            }
                            _ => true,
                        }
                    } else {
                        true
                    };
                    if ver_matches && src_matches {
                        path_has_own_alias |=
                            dep_source.is_none() && is_path(alias) && !direct_path;
                        matched_aliases.push(alias.clone());
                    }
                }
            }

            let is_linking_kind = super::pipelining::is_linking_kind(&unit.kind)
                || super::pipelining::package_has_build_script(&unit.manifest_path);
            let chosen_artifact = if !is_linking_kind {
                let rmeta = artifact_path.with_extension("rmeta");
                if rmeta.is_file() {
                    rmeta
                } else {
                    artifact_path.clone()
                }
            } else {
                artifact_path.clone()
            };

            let pkg_dir = unit
                .manifest_path
                .parent()
                .unwrap_or(std::path::Path::new("."));
            let lib_src_path = super::planner_paths::normalize_lexically(
                &pkg_toml
                    .lib
                    .as_ref()
                    .and_then(|l| l.path.as_ref())
                    .map(|p| pkg_dir.join(p))
                    .unwrap_or_else(|| pkg_dir.join("src").join("lib.rs")),
            );
            // The unit tests of a package that lists itself under [dev-dependencies] name the
            // crate from outside and do link the library; the planner gave them that dependency.
            let self_dev_names = super::planner_deps::self_dev_dependency_names(
                &pkg_toml,
                &unit.manifest_path,
                &unit.package_name,
            );
            let dev_depends_on_itself = !self_dev_names.is_empty();
            let is_self_lib = unit.kind == "lib"
                || unit.kind == "proc-macro"
                || (unit.src_path == lib_src_path && !dev_depends_on_itself);

            let mut add_extern = |name: &str, path: &PathBuf| {
                let clean = name.replace('-', "_");
                // A library never links itself, but a shim does link a different version of
                // a package with its own name: rand_core 0.3 does `extern crate rand_core
                // as core4;` for rand_core 0.4. Only the unit's own package (same id) is
                // skipped; a same-named other package keeps its --extern.
                if is_self_lib && is_own_lib && clean == unit.package_name.replace('-', "_") {
                    return;
                }
                if !extern_crates
                    .iter()
                    .any(|(n, _): &(String, PathBuf)| n == &clean)
                {
                    extern_crates.push((clean, path.clone()));
                }
            };

            if is_own_lib || matched_aliases.is_empty() {
                add_extern(dep_crate, &chosen_artifact);
                if dep_crate != norm_pkg {
                    add_extern(&norm_pkg, &chosen_artifact);
                }
                // Every unit that sees dev-dependencies (unit and integration tests, benches,
                // examples) of a package that dev-depends on itself under another name
                // (`me = { path = ".", package = "pkg" }`) imports the library as `me` too.
                let sees_dev_deps =
                    matches!(unit.kind.as_str(), "test" | "custom-test" | "example");
                if is_own_lib && sees_dev_deps {
                    for name in &self_dev_names {
                        add_extern(name, &chosen_artifact);
                    }
                }
            } else {
                for alias in matched_aliases {
                    add_extern(&alias, &chosen_artifact);
                }
                // A path dependency under the package's own name names the path package, not
                // this registry or git one: walkdir-list has `walkdir = { path = ".." }` next to
                // `walkdir2 = { package = "walkdir", version = "2" }`.
                let different_source = dep_source
                    .is_some_and(|source| unaliased_conflicts(&pkg_toml, pkg_name_only, source));
                if !path_has_own_alias
                    && !different_source
                    && pkg_toml.has_direct_dep_named(pkg_name_only, dep_version)
                {
                    add_extern(dep_crate, &chosen_artifact);
                    if dep_crate != norm_pkg {
                        add_extern(&norm_pkg, &chosen_artifact);
                    }
                }
            }
        }
    }

    std_externs.sort();
    extern_crates.extend(std_externs);
    extern_crates
}

/// A direct path or Git declaration must not take an alias's registry artifact.
fn unaliased_conflicts(toml: &CargoToml, name: &str, source: &str) -> bool {
    let norm = name.replace('-', "_");
    let mut tables = vec![
        &toml.dependencies,
        &toml.build_dependencies,
        &toml.dev_dependencies,
    ];
    for spec in toml.target.values() {
        tables.extend([
            &spec.dependencies,
            &spec.build_dependencies,
            &spec.dev_dependencies,
        ]);
    }
    let git = source.strip_prefix("git+");
    tables.into_iter().flatten().any(|(alias, dep)| {
        if alias.replace('-', "_") != norm {
            return false;
        }
        match dep {
            TomlDependency::Simple(_) => git.is_some(),
            TomlDependency::Detailed(d) => {
                d.package_name
                    .as_deref()
                    .is_none_or(|p| p.replace('-', "_") == norm)
                    && (d.path.is_some()
                        || match git {
                            Some(repo) => !git_aliases::matches_git(d, repo),
                            None => d.git.is_some(),
                        })
            }
        }
    })
}

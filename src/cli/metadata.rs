/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::metadata_inherit::Patches;
use crate::adapter::rust::cargo_json::package_id;
use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::registry_config::RegistryConfig;
use crate::adapter::rust::{RustAdapter, RustBuildOptions};
use crate::cli::MetadataArgs;
use anstream::{eprintln, println};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

mod edges;
mod no_deps;
mod package;

use edges::{declaration_edges, dependency_kinds, EdgeTarget};
use package::{package_json, PackageEntry};

pub fn handle_metadata(args: &MetadataArgs) -> i32 {
    match metadata_json(args) {
        Ok(value) => match serde_json::to_string(&value) {
            Ok(output) => {
                println!("{output}");
                0
            }
            Err(err) => {
                eprintln!("mitts metadata: failed to serialize JSON: {err}");
                1
            }
        },
        Err(err) => {
            crate::cli::ui::Ui::report_error(&err);
            1
        }
    }
}

fn metadata_json(args: &MetadataArgs) -> Result<Value> {
    if args.format_version != 1 {
        anyhow::bail!(
            "unsupported metadata format version {}; supported version is 1",
            args.format_version
        );
    }
    let mut opt = RustBuildOptions {
        manifest_path: crate::cli::manifest_discovery::discover_manifest(&args.manifest_path),
        package: args.package.clone(),
        features: args.features.clone(),
        no_default_features: args.no_default_features,
        all_features: args.all_features,
        cache_dir: args.cache_dir.clone(),
        target_triple: args.filter_platform.clone(),
        locked: args.locked || args.frozen,
        offline: args.offline || args.frozen,
        frozen: args.frozen,
        ..Default::default()
    };
    crate::cli::manifest_discovery::select_workspace_member(&mut opt, true);
    if args.no_deps {
        return no_deps::json_of(&opt);
    }
    metadata_for(&opt, args.package.clone(), args.filter_platform.is_none())
}

/// The `cargo metadata` document for a plan made with `opt` (`mitts tree` plans in test
/// mode, so that dev-dependencies are part of the graph).
/// `all_platforms`: the graph of every platform and every kind of dependency, as `cargo
/// metadata` reports it without `--filter-platform` (`tree` filters by the host).
pub(crate) fn metadata_for(
    opt: &RustBuildOptions,
    package: Option<String>,
    all_platforms: bool,
) -> Result<Value> {
    let mut opt = opt.clone();
    opt.inspect_only = true;
    let opt = &opt;
    // Without a platform filter the graph has what any platform needs.
    let every_platform =
        all_platforms.then(crate::adapter::rust::target_filter::EveryPlatform::begin);
    let mut plan = RustAdapter::explain_plan(opt)?;
    drop(every_platform);
    // Under `-Z build-std` the plan also builds the standard library from `rust-src`. Cargo
    // resolves that apart from the workspace and leaves it out of the metadata; edges from
    // the workspace to `alloc` or `core` there break tools such as cargo-nextest (#354).
    plan.units.retain(|unit| !unit.is_std);
    let mut packages = BTreeMap::<String, PackageEntry>::new();
    let mut unit_packages = HashMap::<String, String>::new();

    for unit in &plan.units {
        let cargo_id = package_id::of(
            &unit.package_id,
            &unit.package_name,
            &unit.version,
            &unit.manifest_path,
        );
        unit_packages.insert(unit.unit_id(), unit.package_id.clone());
        if !packages.contains_key(&unit.package_id) {
            let manifest = CargoToml::from_file(&unit.manifest_path).with_context(|| {
                format!(
                    "failed to parse package manifest {}",
                    unit.manifest_path.display()
                )
            })?;
            let source = package_id::source(&unit.package_id);
            packages.insert(
                unit.package_id.clone(),
                PackageEntry {
                    cargo_id,
                    name: unit.package_name.clone(),
                    version: unit.version.clone(),
                    source,
                    manifest_path: unit.manifest_path.clone(),
                    manifest,
                    is_workspace: unit.is_workspace,
                    features: BTreeSet::new(),
                },
            );
        }
        let entry = packages.get_mut(&unit.package_id).unwrap();
        entry.is_workspace |= unit.is_workspace;
        entry.features.extend(unit.features.iter().cloned());
    }

    let package_id_by_unit_id = unit_packages;
    let cargo_ids_by_internal: HashMap<String, String> = packages
        .iter()
        .map(|(internal, entry)| (internal.clone(), entry.cargo_id.clone()))
        .collect();
    let package_names_by_id: HashMap<String, String> = packages
        .values()
        .map(|entry| (entry.cargo_id.clone(), entry.name.clone()))
        .collect();
    let package_versions_by_id: HashMap<String, String> = packages
        .values()
        .map(|entry| (entry.cargo_id.clone(), entry.version.clone()))
        .collect();
    let package_sources_by_id: HashMap<String, Option<String>> = packages
        .values()
        .map(|entry| (entry.cargo_id.clone(), entry.source.clone()))
        .collect();

    // Per package: its directory and its library's crate name (`[lib] name`, else the
    // package name), what path declarations and unrenamed extern names are matched by.
    let package_dirs_by_id: HashMap<String, (PathBuf, String)> = packages
        .values()
        .map(|entry| {
            let lib = entry
                .manifest
                .lib
                .as_ref()
                .and_then(|l| l.name.clone())
                .unwrap_or_else(|| entry.name.clone())
                .replace('-', "_");
            let dir = entry
                .manifest_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            (entry.cargo_id.clone(), (dir, lib))
        })
        .collect();
    // The workspace root's `[patch]` tables (none when the manifest cannot be read here).
    // Lexically normalized as the planner normalizes it: `sub/../Cargo.toml` must not make
    // the config of `sub/` apply.
    let root_manifest_path = super::metadata_deps::lexical(&std::path::absolute(
        super::project_info::starting_manifest(&opt.manifest_path)?,
    )?);
    let patches = match CargoToml::from_file(&root_manifest_path) {
        Ok(root) => Patches::of(&root_manifest_path, &root),
        Err(_) => Patches::of(&root_manifest_path, &CargoToml::default()),
    };
    // `registry = "<name>"` declarations are matched to the index the name stands for, in
    // the configuration the resolver read: the one that applies to the workspace root,
    // where the lockfile is resolved.
    let registries = RegistryConfig::load(patches.root())?;
    // Without a platform filter Cargo's graph is the lockfile's: every dependency of every
    // platform and kind. The plan covers the host only, so the lock adds the rest.
    let lock = all_platforms
        .then(|| {
            super::project_info::workspace_root(&root_manifest_path)
                .ok()
                .and_then(|root| {
                    crate::adapter::rust::lockfile::CargoLock::from_file(
                        &root.with_file_name("Cargo.lock"),
                    )
                    .ok()
                })
        })
        .flatten();
    let id_by_name_version: HashMap<(String, String), String> = packages
        .values()
        .map(|e| ((e.name.clone(), e.version.clone()), e.cargo_id.clone()))
        .collect();
    let platform_filter = if all_platforms {
        None
    } else {
        Some(opt.target_triple.as_deref())
    };
    // By package, as Cargo orders them: `anstyle` before `anstyle-parse`.
    let mut ordered: Vec<(&String, &PackageEntry)> = packages.iter().collect();
    ordered.sort_by_key(|(id, entry)| {
        let version = semver::Version::parse(&entry.version).ok();
        (entry.name.as_str(), version, id.as_str())
    });
    let mut nodes = Vec::new();
    for (internal_id, entry) in ordered.iter().copied() {
        let mut outgoing = BTreeMap::<String, BTreeSet<String>>::new();
        if let Some(lock) = &lock {
            let locked = lock
                .packages
                .iter()
                .find(|p| p.name == entry.name && p.version == entry.version);
            for spec in locked
                .map(|p| p.dependencies.as_slice())
                .unwrap_or_default()
            {
                let (name, version, _) =
                    crate::adapter::rust::dependency_check::parse_package_spec(spec);
                let child_id = match version {
                    Some(v) => id_by_name_version.get(&(name.to_string(), v.to_string())),
                    None => packages
                        .values()
                        .find(|e| e.name == name)
                        .map(|e| &e.cargo_id),
                };
                let Some(child_id) = child_id else { continue };
                if child_id == &entry.cargo_id {
                    continue;
                }
                for kind in dependency_kinds(
                    &entry.manifest,
                    name,
                    None,
                    entry.manifest_path.parent().unwrap_or(Path::new(".")),
                    true,
                    entry.is_workspace,
                ) {
                    outgoing.entry(child_id.clone()).or_default().insert(kind);
                }
            }
        }
        for unit in plan
            .units
            .iter()
            .filter(|unit| &unit.package_id == internal_id)
        {
            for dependency in &unit.dependencies {
                let Some(child_internal_id) = package_id_by_unit_id.get(dependency) else {
                    continue;
                };
                let Some(child_id) = cargo_ids_by_internal.get(child_internal_id) else {
                    continue;
                };
                if child_id == &entry.cargo_id {
                    continue;
                }
                let child_name = package_names_by_id
                    .get(child_id)
                    .map(String::as_str)
                    .unwrap_or("");
                let kinds = dependency_kinds(
                    &entry.manifest,
                    child_name,
                    platform_filter.flatten(),
                    entry.manifest_path.parent().unwrap_or(Path::new(".")),
                    platform_filter.is_none(),
                    entry.is_workspace,
                );
                for kind in kinds {
                    outgoing.entry(child_id.clone()).or_default().insert(kind);
                }
            }
        }
        // One edge per extern crate name, as Cargo writes them: a package declared under two
        // keys (`old = { package = "rand" }` next to `rand`) is two edges, each with the kinds
        // of its own declarations.
        let mut deps = outgoing
            .into_iter()
            .flat_map(|(pkg, kinds)| {
                let package = package_names_by_id.get(&pkg).cloned().unwrap_or_default();
                let version = package_versions_by_id
                    .get(&pkg)
                    .cloned()
                    .unwrap_or_default();
                let active: Vec<String> = kinds.into_iter().collect();
                let source = package_sources_by_id.get(&pkg).cloned().flatten();
                let (dir, lib_name) = package_dirs_by_id.get(&pkg).cloned().unwrap_or_default();
                let child = EdgeTarget {
                    name: &package,
                    version: &version,
                    source: source.as_deref(),
                    dir: &dir,
                    lib_name: &lib_name,
                };
                declaration_edges(
                    &entry.manifest,
                    entry.manifest_path.parent().unwrap_or(Path::new(".")),
                    &patches,
                    &entry.features,
                    &registries,
                    &child,
                    &active,
                )
                .into_iter()
                .map(move |(name, edge_kinds)| {
                    let mut dep_kinds = edge_kinds
                        .iter()
                        .map(|kind| serde_json::from_str::<Value>(kind).unwrap_or(Value::Null))
                        .collect::<Vec<_>>();
                    dep_kinds.sort_by_key(super::metadata_deps::kind_order);
                    json!({"name": name, "pkg": pkg.clone(), "dep_kinds": dep_kinds})
                })
                .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        deps.sort_by_key(|dep| {
            let id = dep["pkg"].as_str().unwrap_or_default();
            let version = package_versions_by_id.get(id);
            (
                package_names_by_id.get(id).cloned(),
                version.and_then(|v| semver::Version::parse(v).ok()),
                id.to_string(),
            )
        });
        let dependencies = deps
            .iter()
            .map(|dependency| dependency["pkg"].clone())
            .collect::<Vec<_>>();
        nodes.push(json!({
            "id": entry.cargo_id,
            "deps": deps,
            "dependencies": dependencies,
            "features": entry.features,
        }));
    }

    let package_values = ordered
        .iter()
        .map(|(_, entry)| package_json(entry, &registries))
        .collect::<Result<Vec<_>>>()?;
    // In Cargo's order: the root package and the listed members as declared, then the
    // members it adds itself (path dependencies inside the workspace) by name.
    let declared: Vec<String> = super::project_info::workspace_root(&plan.manifest_path)
        .and_then(|root| super::project_info::local_package_dirs(&root))
        .map(|dirs| dirs.into_iter().map(|(name, _)| name).collect())
        .unwrap_or_default();
    let mut members: Vec<&PackageEntry> = packages
        .values()
        .filter(|entry| entry.is_workspace)
        .collect();
    members.sort_by_key(|entry| {
        (
            declared
                .iter()
                .position(|n| *n == entry.name)
                .unwrap_or(usize::MAX),
            entry.name.clone(),
        )
    });
    let workspace_members = members
        .into_iter()
        .map(|entry| entry.cargo_id.clone())
        .collect::<Vec<_>>();
    let root_manifest = CargoToml::from_file(&plan.manifest_path)?;
    let root_name = package.or_else(|| {
        root_manifest
            .package
            .as_ref()
            .map(|package| package.name.clone())
    });
    let root = root_name.and_then(|name| {
        packages
            .values()
            .find(|entry| entry.name == name && entry.is_workspace)
            .map(|entry| entry.cargo_id.clone())
    });
    let workspace_root =
        crate::adapter::rust::compiler_resolve::find_workspace_root(&plan.manifest_path);
    let workspace_default_members = root_manifest
        .workspace
        .as_ref()
        .map(|workspace| workspace.default_members.clone())
        .filter(|members| !members.is_empty())
        .map(|members| {
            packages
                .values()
                .filter(|entry| entry.is_workspace)
                .filter(|entry| {
                    let relative = entry
                        .manifest_path
                        .parent()
                        .and_then(|path| path.strip_prefix(&workspace_root).ok())
                        .map(|path| path.to_string_lossy().trim_end_matches('/').to_string())
                        .unwrap_or_default();
                    members.iter().any(|member| {
                        let member = member.trim_start_matches("./").trim_end_matches('/');
                        member == entry.name
                            || member == relative
                            || (member == "." && relative.is_empty())
                    })
                })
                .map(|entry| entry.cargo_id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            if root_manifest.workspace.is_some() {
                workspace_members.clone()
            } else {
                root.clone().into_iter().collect()
            }
        });

    let root_manifest = workspace_root.join("Cargo.toml");
    let target_directory = target_directory(&root_manifest, opt);
    Ok(json!({
        "packages": package_values,
        "workspace_members": workspace_members,
        "workspace_default_members": workspace_default_members,
        "resolve": {"root": root, "nodes": nodes},
        "target_directory": target_directory,
        "build_directory": target_directory,
        "metadata": workspace_metadata(&root_manifest),
        "workspace_root": workspace_root,
        "version": 1,
    }))
}

/// The target directory of the workspace itself: Cargo names it also when a platform is asked
/// for, whose own directory in it a build with `--target` would use.
fn target_directory(root: &Path, opt: &RustBuildOptions) -> PathBuf {
    let opt = RustBuildOptions {
        target_triple: None,
        ..opt.clone()
    };
    let workspace = root.parent().unwrap_or(Path::new("."));
    let found = RustAdapter::resolve_target_dir_without_tags(root, &opt);
    workspace.join(found.unwrap_or_else(|_| PathBuf::from("target")))
}

/// `[workspace.metadata]` of the root manifest, which Mitts itself reads only parts of.
fn workspace_metadata(root: &Path) -> Value {
    let manifest = std::fs::read_to_string(root).unwrap_or_default();
    let manifest: toml::Table = toml::from_str(&manifest).unwrap_or_default();
    json!(manifest.get("workspace").and_then(|w| w.get("metadata")))
}

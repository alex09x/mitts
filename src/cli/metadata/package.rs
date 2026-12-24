/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The record of one package in `mitts metadata`.

use super::super::metadata_deps::package_dependencies;
use crate::adapter::rust::cargo_json::target;
use crate::adapter::rust::git_source::plain_source;
use crate::adapter::rust::manifest::{CargoToml, DiscoveredTarget, TestRole, TomlDependency};
use crate::adapter::rust::registry_config::RegistryConfig;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct PackageEntry {
    pub cargo_id: String,
    pub name: String,
    pub version: String,
    pub source: Option<String>,
    pub manifest_path: PathBuf,
    pub manifest: CargoToml,
    pub is_workspace: bool,
    pub features: BTreeSet<String>,
}

/// The targets in Cargo's order: the library, then the binaries, examples, integration tests
/// and benchmarks, each by name, and the build script.
fn package_targets(manifest: &CargoToml, package_dir: &Path) -> Vec<Value> {
    let mut targets = manifest.discover_targets(package_dir);
    let tests = manifest.discover_test_targets(package_dir);
    let is_integration = |t: &DiscoveredTarget| t.test_role == Some(TestRole::Integration);
    targets.extend(tests.into_iter().filter(is_integration));
    targets.extend(manifest.discover_bench_targets(package_dir));
    let mut seen = BTreeSet::new();
    targets.retain(|t| seen.insert((t.name.clone(), t.kind.clone(), t.src_path.clone())));
    targets.sort_by_key(|t| {
        let group = match (t.kind.as_str(), &t.test_role) {
            ("bin", _) => 1,
            ("example", _) => 2,
            ("test", Some(TestRole::Bench)) => 4,
            ("test", _) => 3,
            _ => 0,
        };
        (group, t.name.clone())
    });
    let mut values: Vec<Value> = targets
        .iter()
        .map(|t| target::of_target(manifest, t))
        .collect();
    let script = crate::adapter::rust::build_script::resolve_build_script_path_with_toml(
        package_dir,
        manifest,
    );
    values.extend(script.map(|script| target::of_build_script(manifest, &script)));
    values
}

/// The features, with the one that every optional dependency has of its own (`log = ["dep:log"]`)
/// unless some feature names the dependency with `dep:`.
fn features(manifest: &CargoToml) -> BTreeMap<String, Vec<String>> {
    let mut features: BTreeMap<String, Vec<String>> =
        manifest.features.clone().into_iter().collect();
    let explicit: BTreeSet<String> = features
        .values()
        .flatten()
        .filter_map(|value| value.strip_prefix("dep:").map(str::to_string))
        .collect();
    let of_platforms = manifest.target.values();
    let tables = of_platforms
        .flat_map(|spec| [&spec.dependencies, &spec.build_dependencies])
        .chain([&manifest.dependencies, &manifest.build_dependencies]);
    for (name, dependency) in tables.flatten() {
        let optional =
            matches!(dependency, TomlDependency::Detailed(d) if d.optional == Some(true));
        if optional && !explicit.contains(name) {
            features
                .entry(name.clone())
                .or_insert_with(|| vec![format!("dep:{name}")]);
        }
    }
    features
}

pub(super) fn package_json(entry: &PackageEntry, registries: &RegistryConfig) -> Result<Value> {
    let package = entry.manifest.package.as_ref();
    let package_dir = entry
        .manifest_path
        .parent()
        .context("package manifest has no parent directory")?;
    let targets = package_targets(&entry.manifest, package_dir);
    let dependencies = package_dependencies(&entry.manifest, package_dir, registries);
    // The fields Mitts itself never reads are not in the typed manifest.
    let raw = std::fs::read(&entry.manifest_path)
        .map_err(anyhow::Error::from)
        .and_then(|text| super::super::package_inherit::load(&text, package_dir))
        .with_context(|| format!("failed to read {}", entry.manifest_path.display()))?;
    let raw_package = raw.get("package").and_then(toml::Value::as_table);
    let field = |name: &str| raw_package.and_then(|package| package.get(name));
    let readme = raw_package
        .map(|package| super::super::registry_metadata::readme(package, package_dir))
        .transpose()?
        .flatten();
    let list = |name: &str| field(name).map_or_else(|| json!([]), |value| json!(value));
    // As Cargo: `null` without a restriction, `[]` for `publish = false`, else the registries.
    let publish = match field("publish") {
        None | Some(toml::Value::Boolean(true)) => Value::Null,
        Some(toml::Value::Boolean(false)) => json!([]),
        Some(registries) => json!(registries),
    };
    let mut value = json!({
        "id": entry.cargo_id,
        "name": entry.name,
        "version": entry.version,
        "source": entry.source.as_deref().map(plain_source),
        "manifest_path": entry.manifest_path,
        "description": package.and_then(|p| p.description.clone()),
        "homepage": package.and_then(|p| p.homepage.clone()),
        "repository": package.and_then(|p| p.repository.clone()),
        "authors": package.and_then(|p| p.authors.clone()).unwrap_or_default(),
        "license": package.and_then(|p| p.license.clone()),
        "readme": readme,
        "links": package.and_then(|p| p.links.clone()),
        "edition": package.and_then(|p| p.edition.clone()).unwrap_or_else(|| "2015".to_string()),
        "features": features(&entry.manifest),
        "dependencies": dependencies,
        "targets": targets,
        "categories": list("categories"),
        "keywords": list("keywords"),
        "documentation": field("documentation"),
        // An inherited one leads from the package to the workspace's file.
        "license_file": package.and_then(|p| p.license_file.clone()),
        "default_run": field("default-run"),
        "rust_version": package.and_then(|p| p.rust_version.clone()),
        "publish": publish,
        "metadata": field("metadata"),
    });
    if let Some(hints) = raw.get("hints") {
        value["hints"] = json!(hints);
    }
    Ok(value)
}

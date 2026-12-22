/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts metadata --no-deps`.

use super::package::{package_json, PackageEntry};
use super::workspace_metadata;
use crate::adapter::rust::cargo_json::package_id;
use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::registry_config::RegistryConfig;
use crate::adapter::rust::RustBuildOptions;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

/// `metadata --no-deps`: the workspace members from their manifests alone, without
/// resolving or fetching any dependency, and no resolve graph, as Cargo prints it.
pub(super) fn json_of(opt: &RustBuildOptions) -> Result<Value> {
    let start = super::super::project_info::starting_manifest(&opt.manifest_path)?;
    let root = super::super::project_info::workspace_root(&start)?;
    let root_manifest = CargoToml::from_file(&root)?;
    let registries = RegistryConfig::load(root.parent().unwrap_or(Path::new(".")))?;
    let mut packages = Vec::new();
    let mut members = Vec::new();
    for (_, dir) in super::super::project_info::local_package_dirs(&root)? {
        let manifest_path = dir.join("Cargo.toml");
        let manifest = CargoToml::from_file(&manifest_path).with_context(|| {
            format!(
                "failed to parse package manifest {}",
                manifest_path.display()
            )
        })?;
        let Some(package) = manifest.package.clone() else {
            continue;
        };
        let version = package
            .version
            .clone()
            .unwrap_or_else(|| "0.0.0".to_string());
        let canonical = dir.canonicalize().unwrap_or(dir.clone());
        let entry = PackageEntry {
            cargo_id: package_id::of("", &package.name, &version, &canonical.join("Cargo.toml")),
            name: package.name.clone(),
            version,
            source: None,
            manifest_path: manifest_path.clone(),
            manifest,
            is_workspace: true,
            features: BTreeSet::new(),
        };
        members.push(entry.cargo_id.clone());
        packages.push(package_json(&entry, &registries)?);
    }
    let workspace_root = root.parent().unwrap_or(Path::new(".")).to_path_buf();
    let target_directory = super::target_directory(&root, opt);
    let defaults = root_manifest
        .workspace
        .as_ref()
        .map(|w| w.default_members.clone())
        .filter(|d| !d.is_empty());
    let default_members: Vec<String> = match defaults {
        Some(defaults) => members
            .iter()
            .zip(packages.iter())
            .filter(|(_, p)| {
                let dir = Path::new(p["manifest_path"].as_str().unwrap_or("")).parent();
                let rel = dir
                    .and_then(|d| d.strip_prefix(&workspace_root).ok())
                    .map(|d| d.to_string_lossy().trim_end_matches('/').to_string())
                    .unwrap_or_default();
                defaults.iter().any(|m| {
                    let m = m.trim_start_matches("./").trim_end_matches('/');
                    (m == "." && rel.is_empty()) || super::super::project_new::glob_match(m, &rel)
                })
            })
            .map(|(id, _)| id.clone())
            .collect(),
        // Without `default-members`: the root package of a non-virtual workspace, every
        // member of a virtual one, as Cargo does.
        None => match &root_manifest.package {
            Some(root_package) => members
                .iter()
                .zip(packages.iter())
                .filter(|(_, p)| p["name"].as_str() == Some(root_package.name.as_str()))
                .filter(|(_, p)| {
                    Path::new(p["manifest_path"].as_str().unwrap_or(""))
                        .parent()
                        .is_some_and(|d| d == workspace_root)
                })
                .map(|(id, _)| id.clone())
                .collect(),
            None => members.clone(),
        },
    };
    Ok(json!({
        "packages": packages,
        "workspace_members": members,
        "workspace_default_members": default_members,
        "resolve": null,
        "target_directory": target_directory,
        "build_directory": target_directory,
        "workspace_root": workspace_root,
        "version": 1,
        "metadata": workspace_metadata(&root),
    }))
}

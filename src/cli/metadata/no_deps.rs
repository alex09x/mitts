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
use super::workspace::Workspace;
use super::workspace_metadata;
use crate::adapter::rust::cargo_json::package_id;
use crate::adapter::rust::registry_config::RegistryConfig;
use crate::adapter::rust::RustBuildOptions;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

/// `metadata --no-deps`: the workspace members from their manifests alone, without
/// resolving or fetching any dependency, and no resolve graph, as Cargo prints it.
pub(super) fn json_of(opt: &RustBuildOptions, workspace: &Workspace) -> Result<Value> {
    let workspace_root = workspace.root.parent().unwrap_or(Path::new("."));
    let registries = RegistryConfig::load(workspace_root)?;
    let mut packages = Vec::new();
    let mut ids = Vec::new();
    for member in &workspace.members {
        let package = member.manifest.package.as_ref();
        let version = package.and_then(|package| package.version.clone());
        let version = version.unwrap_or_else(|| "0.0.0".to_string());
        let real = member.dir.canonicalize().unwrap_or(member.dir.clone());
        let entry = PackageEntry {
            cargo_id: package_id::of("", &member.name, &version, &real.join("Cargo.toml")),
            name: member.name.clone(),
            version,
            source: None,
            manifest_path: member.dir.join("Cargo.toml"),
            manifest: member.manifest.clone(),
            is_workspace: true,
            features: BTreeSet::new(),
        };
        packages.push(package_json(&entry, &registries)?);
        ids.push((member.name.as_str(), entry.cargo_id));
    }
    let id_of = |name: &String| ids.iter().find(|(member, _)| member == name);
    let default: Vec<&String> = workspace
        .default
        .iter()
        .filter_map(|name| Some(&id_of(name)?.1))
        .collect();
    let target_directory = super::target_directory(&workspace.root, opt);
    Ok(json!({
        "packages": packages,
        "workspace_members": ids.iter().map(|(_, id)| id).collect::<Vec<_>>(),
        "workspace_default_members": default,
        "resolve": null,
        "target_directory": target_directory,
        "build_directory": target_directory,
        "workspace_root": workspace_root,
        "version": 1,
        "metadata": workspace_metadata(&workspace.root),
    }))
}

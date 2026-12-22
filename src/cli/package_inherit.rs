/*
 * Mitts Build — workspace inheritance in a published manifest
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A published manifest stands alone: every `workspace = true` in `[package]`, the
//! dependency tables and `[lints]` is replaced with what the workspace root says.

use anyhow::{Context, Result};
use std::path::Path;
use toml::{Table, Value};

fn inherits(value: &Value) -> bool {
    value
        .as_table()
        .and_then(|t| t.get("workspace"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The manifest of the package in `dir`, with nothing left to inherit.
pub fn load(manifest: &[u8], dir: &Path) -> Result<Table> {
    let mut table: Table = toml::from_str(std::str::from_utf8(manifest)?)?;
    let package_inherits = table
        .get("package")
        .and_then(Value::as_table)
        .is_some_and(|package| package.values().any(inherits));
    let dependency_inherits = super::package_manifest::dependency_tables(&mut table)
        .iter()
        .any(|(_, deps)| deps.values().any(inherits));
    let lints_inherit = table.get("lints").is_some_and(inherits);
    if !package_inherits && !dependency_inherits && !lints_inherit {
        return Ok(table);
    }
    let root = super::project_info::workspace_root(&dir.join("Cargo.toml"))?;
    let root_table: Table = toml::from_str(&std::fs::read_to_string(&root)?)?;
    let workspace = root_table
        .get("workspace")
        .and_then(Value::as_table)
        .context("the manifest inherits from a workspace, but no workspace was found")?;
    let root_dir = root.parent().unwrap_or(Path::new("."));

    if let Some(package) = table.get_mut("package").and_then(Value::as_table_mut) {
        let shared = workspace.get("package").and_then(Value::as_table);
        for (key, value) in package.iter_mut().filter(|(_, value)| inherits(value)) {
            let found = shared
                .and_then(|shared| shared.get(key))
                .with_context(|| format!("`workspace.package.{key}` was not defined"))?;
            *value = match (key.as_str(), found.as_str()) {
                // Declared relative to the workspace root.
                ("readme" | "license-file", Some(path)) => from_package(dir, root_dir, path).into(),
                _ => found.clone(),
            };
        }
    }
    let member_disables_defaults = table
        .get("package")
        .and_then(|package| package.get("edition"))
        .and_then(Value::as_str)
        .and_then(|edition| edition.parse::<u32>().ok())
        .is_some_and(|edition| edition >= 2024);
    let shared = workspace.get("dependencies").and_then(Value::as_table);
    for (_, deps) in super::package_manifest::dependency_tables(&mut table) {
        for (alias, value) in deps.iter_mut().filter(|(_, value)| inherits(value)) {
            let found = shared
                .and_then(|shared| shared.get(alias))
                .with_context(|| format!("`workspace.dependencies.{alias}` was not defined"))?;
            let own = value.as_table().cloned().unwrap_or_default();
            *value = Value::Table(merged(own, found, root_dir, member_disables_defaults));
        }
    }
    if lints_inherit {
        let lints = workspace
            .get("lints")
            .context("`workspace.lints` was not defined")?;
        table.insert("lints".into(), lints.clone());
    }
    Ok(table)
}

/// `path`, declared at the workspace root, as seen from the package directory.
fn from_package(dir: &Path, root_dir: &Path, path: &str) -> String {
    let absolute = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let depth = absolute(dir)
        .strip_prefix(absolute(root_dir))
        .map_or(0, |inner| inner.components().count());
    format!("{}{path}", "../".repeat(depth))
}

/// A member's `{ workspace = true, … }` over the workspace's declaration: features add up,
/// `optional` is the member's, and default features follow Cargo's rule (a member turns
/// them on, and off only from edition 2024).
fn merged(own: Table, shared: &Value, root_dir: &Path, disables_defaults: bool) -> Table {
    let mut spec = match shared {
        Value::Table(table) => table.clone(),
        other => Table::from_iter([("version".to_string(), other.clone())]),
    };
    if let Some(path) = spec.get("path").and_then(Value::as_str) {
        let path = root_dir.join(path).to_string_lossy().into_owned();
        spec.insert("path".into(), path.into());
    }
    for (key, value) in own {
        match (key.as_str(), value) {
            ("workspace", _) => {}
            ("features", Value::Array(extra)) => {
                let features = spec
                    .entry("features")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(features) = features.as_array_mut() {
                    for feature in extra {
                        if !features.contains(&feature) {
                            features.push(feature);
                        }
                    }
                }
            }
            ("default-features", Value::Boolean(false)) if !disables_defaults => {}
            (_, value) => {
                spec.insert(key, value);
            }
        }
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_gets_the_workspace_fields_dependencies_and_lints() {
        let temp = tempfile::tempdir().unwrap();
        let member = temp.path().join("crates/a");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(member.join("src/lib.rs"), "").unwrap();
        std::fs::write(
            temp.path().join("Cargo.toml"),
            "[workspace]\nmembers=['crates/a']\n\
             [workspace.package]\nversion='1.2.3'\nreadme='README.md'\nkeywords=['k']\n\
             [workspace.dependencies]\nserde={version='1',features=['derive'],default-features=false}\nlog='0.4'\n\
             [workspace.lints.rust]\nunsafe_code='forbid'\n",
        )
        .unwrap();
        let manifest = "[package]\nname='a'\nversion.workspace=true\nedition='2021'\n\
             readme.workspace=true\nkeywords.workspace=true\n\
             [dependencies]\nserde={workspace=true,features=['rc'],optional=true}\n\
             [target.'cfg(unix)'.dependencies]\nlog={workspace=true,default-features=false}\n\
             [lints]\nworkspace=true\n";
        std::fs::write(member.join("Cargo.toml"), manifest).unwrap();
        let table = load(manifest.as_bytes(), &member).unwrap();
        let package = table["package"].as_table().unwrap();
        assert_eq!(package["version"].as_str(), Some("1.2.3"));
        assert_eq!(package["readme"].as_str(), Some("../../README.md"));
        assert_eq!(package["keywords"][0].as_str(), Some("k"));
        let serde = table["dependencies"]["serde"].as_table().unwrap();
        assert_eq!(serde["features"].as_array().unwrap().len(), 2);
        assert_eq!(serde["optional"].as_bool(), Some(true));
        assert_eq!(serde["default-features"].as_bool(), Some(false));
        assert!(!serde.contains_key("workspace"));
        let log = &table["target"]["cfg(unix)"]["dependencies"]["log"];
        assert_eq!(log["version"].as_str(), Some("0.4"));
        // Edition 2021: a member cannot turn inherited default features off.
        assert!(log.get("default-features").is_none());
        assert_eq!(
            table["lints"]["rust"]["unsafe_code"].as_str(),
            Some("forbid")
        );
    }

    #[test]
    fn a_field_the_workspace_does_not_define_is_named() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = "[workspace]\n[package]\nname='a'\nversion.workspace=true\n";
        std::fs::write(temp.path().join("Cargo.toml"), manifest).unwrap();
        let error = load(manifest.as_bytes(), temp.path()).unwrap_err();
        assert!(error.to_string().contains("workspace.package.version"));
    }
}

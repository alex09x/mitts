/*
 * Mitts Build — the Cargo.toml a package is published with
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The normalized `Cargo.toml` that goes into a `.crate` archive, as Cargo writes it:
//! no `[workspace]`, `[patch]` or `[replace]`; a `path` or `git` dependency that has a
//! `version` is published as a registry dependency on that version, and a dev-dependency
//! without one is left out; a target whose source file is not in the package is dropped.

use anyhow::{bail, Context, Result};

const SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
const SOURCE_KEYS: [&str; 5] = ["path", "git", "branch", "tag", "rev"];

/// A dependency as it is published. `None`: a dev-dependency with no `version` that only a
/// `path` or `git` locates, which Cargo leaves out of the published manifest.
pub fn published_dependency(
    section: &str,
    alias: &str,
    raw: &toml::Value,
) -> Result<Option<toml::Value>> {
    let Some(spec) = raw.as_table() else {
        return Ok(Some(raw.clone()));
    };
    if !spec.contains_key("path") && !spec.contains_key("git") {
        return Ok(Some(raw.clone()));
    }
    if !spec.contains_key("version") {
        if section == "dev-dependencies" {
            return Ok(None);
        }
        bail!(
            "all dependencies must have a version requirement specified when publishing: \
             dependency `{alias}` does not specify a version"
        );
    }
    let mut spec = spec.clone();
    for key in SOURCE_KEYS {
        spec.remove(key);
    }
    Ok(Some(toml::Value::Table(spec)))
}

/// The dependency tables of a manifest: its own and those under each `[target.*]`.
fn dependency_tables(table: &mut toml::Table) -> Vec<(&'static str, &mut toml::Table)> {
    fn sections<'a>(
        owner: &'a mut toml::Table,
        found: &mut Vec<(&'static str, &'a mut toml::Table)>,
    ) {
        for (key, value) in owner.iter_mut() {
            if key == "target" {
                let platforms = value
                    .as_table_mut()
                    .into_iter()
                    .flat_map(|t| t.iter_mut().map(|(_, platform)| platform));
                for platform in platforms.filter_map(toml::Value::as_table_mut) {
                    sections(platform, found);
                }
            } else if let (Some(section), Some(deps)) = (
                SECTIONS.iter().find(|s| **s == key.as_str()),
                value.as_table_mut(),
            ) {
                found.push((*section, deps));
            }
        }
    }
    let mut found = Vec::new();
    sections(table, &mut found);
    found
}

/// Rewrites every dependency table as it is published.
fn publish_dependencies(table: &mut toml::Table) -> Result<()> {
    for (section, deps) in dependency_tables(table) {
        let entries: Vec<(String, toml::Value)> = std::mem::take(deps).into_iter().collect();
        for (alias, raw) in entries {
            if let Some(value) = published_dependency(section, &alias, &raw)? {
                deps.insert(alias, value);
            }
        }
    }
    Ok(())
}

/// Whether publishing changes a dependency of this manifest (a `path` or `git` given way to
/// `version`, a dev-dependency left out): its package then needs a lock of its own.
pub fn dependencies_rewritten(manifest: &[u8]) -> Result<bool> {
    let mut table: toml::Table = toml::from_str(std::str::from_utf8(manifest)?)?;
    let before = table.clone();
    publish_dependencies(&mut table)?;
    let deps_of = |t: &toml::Table| {
        let mut t = t.clone();
        t.retain(|key, _| key == "target" || SECTIONS.contains(&key));
        t
    };
    Ok(deps_of(&before) != deps_of(&table))
}

/// The manifest with only its dependencies published (no target is dropped), for resolving
/// the package's own lock.
pub fn with_published_dependencies(manifest: &[u8]) -> Result<String> {
    let mut table: toml::Table = toml::from_str(std::str::from_utf8(manifest)?)?;
    for section in ["workspace", "patch", "replace"] {
        table.remove(section);
    }
    publish_dependencies(&mut table)?;
    Ok(toml::to_string(&table)?)
}

/// The normalized `Cargo.toml` of a package whose archive holds the files `included` says
/// it does (paths relative to the package root, `/`-separated), and a warning for each
/// target left out.
pub fn normalize(
    manifest: &[u8],
    included: &dyn Fn(&str) -> bool,
) -> Result<(Vec<u8>, Vec<String>)> {
    let mut table: toml::Table = toml::from_str(std::str::from_utf8(manifest)?)?;
    for section in ["workspace", "patch", "replace"] {
        table.remove(section);
    }
    publish_dependencies(&mut table)?;
    let package = table
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .context("missing package name")?
        .to_owned();
    let warnings = super::package_targets::prune(&mut table, &package, included);
    Ok((toml::to_string(&table)?.into_bytes(), warnings))
}

#[cfg(test)]
#[path = "package_manifest_tests.rs"]
mod tests;

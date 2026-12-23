/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The `dependencies` of a package record in `cargo metadata`, as Cargo writes them: `req`
//! normalized (`1.2` is `^1.2`), `source` the registry's or repository's source id (`null`
//! for a path dependency, which has `path` instead), `registry` the index of an alternative
//! registry, `name` the package and `rename` the manifest key when they differ.

use crate::adapter::rust::manifest::{CargoToml, TomlDependency};
use crate::adapter::rust::registry_config::RegistryConfig;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The dependency records of `manifest` (in `package_dir`) in Cargo's order: the tables one
/// after the other, those of a platform last, and each by its keys.
pub(super) fn package_dependencies(
    manifest: &CargoToml,
    package_dir: &Path,
    registries: &RegistryConfig,
) -> Vec<Value> {
    let mut out = Vec::new();
    type Table = HashMap<String, TomlDependency>;
    let mut add = |table: &Table, kind: Option<&str>, target: Option<&str>| {
        let mut table: Vec<_> = table.iter().collect();
        table.sort_by_key(|(key, _)| *key);
        for (key, dep) in table {
            out.push(record(key, dep, kind, target, package_dir, registries));
        }
    };
    add(&manifest.dependencies, None, None);
    add(&manifest.dev_dependencies, Some("dev"), None);
    add(&manifest.build_dependencies, Some("build"), None);
    let mut platforms: Vec<_> = manifest.target.iter().collect();
    platforms.sort_by_key(|(spec, _)| *spec);
    for (spec, tables) in platforms {
        let spec = platform(spec);
        add(&tables.dependencies, None, Some(&spec));
        add(&tables.build_dependencies, Some("build"), Some(&spec));
        add(&tables.dev_dependencies, Some("dev"), Some(&spec));
    }
    out
}

/// The key of a `[target.<spec>]` table as Cargo prints it: `cfg(target_os="wasi")` becomes
/// `cfg(target_os = "wasi")`.
pub(super) fn platform(spec: &str) -> String {
    if !spec.starts_with("cfg(") {
        return spec.to_string();
    }
    let mut out = String::with_capacity(spec.len() + 8);
    let mut chars = spec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                for c in chars.by_ref() {
                    out.push(c);
                    if c == '"' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            '=' => out.push_str(" = "),
            ',' => out.push_str(", "),
            ')' => {
                // A comma before it says nothing.
                let kept = out.trim_end_matches(", ").len();
                out.truncate(kept);
                out.push(')');
            }
            c => out.push(c),
        }
    }
    out
}

/// Where a `{kind, target}` stands among those of an edge: normal, dev, then build
/// dependencies, and each without a platform first, then by it as Cargo compares platforms.
pub(super) fn kind_order(edge: &Value) -> (u8, u8, String) {
    let kind = match edge["kind"].as_str() {
        None => 0,
        Some("dev") => 1,
        Some(_) => 2,
    };
    let target = edge["target"].as_str().unwrap_or_default();
    let form = match target.strip_prefix("cfg(") {
        None => 0,
        Some(cfg) if cfg.starts_with("not(") => 1,
        Some(cfg) if cfg.starts_with("all(") => 2,
        Some(cfg) if cfg.starts_with("any(") => 3,
        Some(cfg) if !cfg.contains('=') => 4,
        Some(_) => 5,
    };
    (kind, form, target.to_string())
}

/// `path` with `.` and `..` components removed, as Cargo normalizes a dependency path.
pub(super) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn record(
    key: &str,
    dep: &TomlDependency,
    kind: Option<&str>,
    target: Option<&str>,
    package_dir: &Path,
    registries: &RegistryConfig,
) -> Value {
    let detail = match dep {
        TomlDependency::Detailed(d) => Some(d),
        TomlDependency::Simple(_) => None,
    };
    let raw_req = match dep {
        TomlDependency::Simple(req) => req.clone(),
        TomlDependency::Detailed(d) => d.version.clone().unwrap_or_else(|| "*".to_string()),
    };
    let req = semver::VersionReq::parse(&raw_req)
        .map(|r| r.to_string())
        .unwrap_or(raw_req);
    let package = detail.and_then(|d| d.package_name.clone());
    let (name, rename) = match package {
        Some(package) if package != key => (package, Some(key.to_string())),
        _ => (key.to_string(), None),
    };
    let path = detail
        .and_then(|d| d.path.as_deref().filter(|_| d.git.is_none()))
        .map(|p| lexical(&package_dir.join(p)));
    let registry = detail.and_then(|d| d.registry.as_deref());
    let source = match detail {
        Some(d) if d.git.is_some() => {
            let reference = match (&d.branch, &d.tag, &d.rev) {
                (Some(b), _, _) => format!("?branch={b}"),
                (_, Some(t), _) => format!("?tag={t}"),
                (_, _, Some(r)) => format!("?rev={r}"),
                _ => String::new(),
            };
            Some(format!(
                "git+{}{reference}",
                d.git.as_deref().unwrap_or_default()
            ))
        }
        _ if path.is_some() => None,
        _ => registries.lock_source_for_registry(registry).ok(),
    };
    // An alternative registry is named by its index; crates.io is `null`.
    let registry_index = registry
        .filter(|r| *r != "crates-io")
        .and_then(|r| registries.lock_source_for_registry(Some(r)).ok())
        .map(|s| s.trim_start_matches("registry+").to_string());
    let mut out = json!({
        "name": name,
        "source": source,
        "req": req,
        "kind": kind,
        "rename": rename,
        "optional": detail.and_then(|d| d.optional).unwrap_or(false),
        "uses_default_features": detail.and_then(|d| d.default_features).unwrap_or(true),
        "features": detail.and_then(|d| d.features.clone()).unwrap_or_default(),
        "target": target,
        "registry": registry_index,
    });
    if let Some(path) = path {
        out["path"] = json!(path);
    }
    out
}

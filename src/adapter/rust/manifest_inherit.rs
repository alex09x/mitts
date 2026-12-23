/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::manifest::CargoToml;
use super::manifest_models::TomlDependency;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The `[package]` keys a manifest marks `{ workspace = true }` (`edition.workspace = true`
/// or `edition = { workspace = true }`), the only ones Cargo fills from
/// `[workspace.package]`. The typed manifest has already folded that marker into `None`,
/// so the raw TOML is consulted; `rust_version` is reported as `rust-version`.
fn inherited_package_fields(path: &Path) -> std::collections::HashSet<String> {
    let mut opted = std::collections::HashSet::new();
    let Ok(text) = super::manifest_snapshot::read_text(path) else {
        return opted;
    };
    let Ok(raw) = text.parse::<toml::Table>() else {
        return opted;
    };
    let Some(pkg) = raw.get("package").and_then(|p| p.as_table()) else {
        return opted;
    };
    for (key, value) in pkg {
        let inherits = value
            .as_table()
            .and_then(|t| t.get("workspace"))
            .and_then(|w| w.as_bool())
            .unwrap_or(false);
        if inherits {
            opted.insert(key.replace('_', "-"));
        }
    }
    opted
}

/// An ancestor workspace this invocation has already loaded and that does not exclude the
/// package. Cargo checks these before climbing to the nearest `[workspace]`
/// (`find_workspace_root_with_loader`): run from a root whose `members` lists
/// `inside/member`, the member inherits from that root even though `inside/Cargo.toml` is a
/// workspace too; run from `inside/`, only the inner one is loaded and wins (issue 296).
fn loaded_enclosing_workspace(path: &Path) -> Option<(std::path::PathBuf, CargoToml)> {
    let path = std::path::absolute(path).ok()?;
    let pkg_dir = path.parent()?;
    let mut cur = pkg_dir.parent();
    while let Some(dir) = cur {
        if let Some(ws_toml) = super::manifest_snapshot::parsed_workspace(&dir.join("Cargo.toml")) {
            if let (Some(ws), Ok(rel)) = (ws_toml.workspace.as_ref(), pkg_dir.strip_prefix(dir)) {
                if !super::workspace_glob::excluded(&ws.exclude, &ws.members, rel) {
                    return Some((dir.to_path_buf(), ws_toml));
                }
            }
        }
        cur = dir.parent();
    }
    None
}

/// `path`, declared at the workspace root, as seen from the package directory.
pub(crate) fn from_package(dir: &Path, root_dir: &Path, path: &str) -> String {
    let absolute = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let depth = absolute(dir)
        .strip_prefix(absolute(root_dir))
        .map_or(0, |inner| inner.components().count());
    format!("{}{path}", "../".repeat(depth))
}

/// Resolves inherited fields (version, edition, and dependencies) from workspace root.
pub fn resolve_inherited_workspace_fields(manifest: &mut CargoToml, path: &Path) {
    let mut parent = path.parent().and_then(|p| p.parent());
    let mut ws_toml_opt = None;

    if manifest.workspace.is_some() {
        if let Some(pkg_dir) = path.parent() {
            ws_toml_opt = Some((pkg_dir.to_path_buf(), manifest.clone()));
        }
    }

    // An explicit `package.workspace` names the root, as in `find_workspace_root`.
    if ws_toml_opt.is_none() {
        let explicit = manifest
            .package
            .as_ref()
            .and_then(|p| p.workspace.as_deref())
            .zip(path.parent());
        if let Some((ws_rel, pkg_dir)) = explicit {
            let dir = super::planner_paths::normalize_lexically(&pkg_dir.join(ws_rel));
            let candidate = dir.join("Cargo.toml");
            if let Ok(content) = super::manifest_snapshot::read_text(&candidate) {
                if let Ok(ws) = CargoToml::parse(&content) {
                    if ws.workspace.is_some() {
                        ws_toml_opt = Some((dir, ws));
                    }
                }
            }
        }
    }

    if ws_toml_opt.is_none() {
        ws_toml_opt = loaded_enclosing_workspace(path);
    }

    if ws_toml_opt.is_none() {
        while let Some(dir) = parent {
            let candidate = dir.join("Cargo.toml");
            if super::manifest_snapshot::is_manifest_file(&candidate) {
                if let Ok(content) = super::manifest_snapshot::read_text(&candidate) {
                    if let Ok(parent_toml) = CargoToml::parse(&content) {
                        if parent_toml.workspace.is_some() {
                            ws_toml_opt = Some((dir.to_path_buf(), parent_toml));
                            break;
                        }
                    }
                }
            }
            parent = dir.parent();
        }
    }

    let (ws_root, ws_toml) = match ws_toml_opt {
        Some(p) => p,
        None => return,
    };

    let ws = match ws_toml.workspace {
        Some(ref w) => w,
        None => return,
    };

    if let Some(ref mut pkg) = manifest.package {
        if let Some(ref ws_pkg) = ws.package {
            // Cargo inherits a `[workspace.package]` field only where the member wrote
            // `field.workspace = true`; a member that leaves `rust-version` out has none,
            // whatever the workspace declares. winnow's fuzz package did, Mitts gave it the
            // workspace's 1.65.0, and clippy's `incompatible_msrv` fired under Mitts alone.
            let opted = inherited_package_fields(path);
            if pkg.edition.is_none() && opted.contains("edition") {
                if let Some(toml::Value::String(ref ed)) = ws_pkg.get("edition") {
                    pkg.edition = Some(ed.clone());
                }
            }
            if pkg.version.is_none() && opted.contains("version") {
                if let Some(toml::Value::String(ref v)) = ws_pkg.get("version") {
                    pkg.version = Some(v.clone());
                }
            }
            if pkg.rust_version.is_none() && opted.contains("rust-version") {
                if let Some(toml::Value::String(ref rv)) = ws_pkg
                    .get("rust-version")
                    .or_else(|| ws_pkg.get("rust_version"))
                {
                    pkg.rust_version = Some(rv.clone());
                }
            }
            // The other `[workspace.package]` fields a member can inherit, as Cargo fills them.
            let text = |key: &str| ws_pkg.get(key).and_then(|v| v.as_str()).map(String::from);
            for (key, field) in [
                ("description", &mut pkg.description),
                ("homepage", &mut pkg.homepage),
                ("repository", &mut pkg.repository),
                ("license", &mut pkg.license),
            ] {
                if field.is_none() && opted.contains(key) {
                    *field = text(key);
                }
            }
            // Declared relative to the workspace root. Cargo resolves such a path, which gives
            // it the separators of the platform (`..\LICENSE` on Windows).
            let native = |path: String| {
                let path: PathBuf = Path::new(&path).components().collect();
                path.to_string_lossy().into_owned()
            };
            for (key, field) in [
                ("license-file", &mut pkg.license_file),
                ("readme", &mut pkg.readme),
            ] {
                if field.is_none() && opted.contains(key) {
                    let dir = path.parent().unwrap_or(Path::new("."));
                    *field = text(key).map(|file| native(from_package(dir, &ws_root, &file)));
                }
            }
            if pkg.authors.is_none() && opted.contains("authors") {
                pkg.authors = ws_pkg.get("authors").and_then(|v| v.as_array()).map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                });
            }
        }
    }

    // Before edition 2024 Cargo ignores a member's `default-features = false` on an inherited
    // dependency (with a warning); from 2024 on (Cargo 1.99+) the member's `false` applies.
    let member_can_disable_defaults = manifest
        .package
        .as_ref()
        .and_then(|p| p.edition.as_deref())
        .and_then(|e| e.parse::<u32>().ok())
        .is_some_and(|e| e >= 2024);

    // Only a declaration with `workspace = true` inherits `[workspace.dependencies]`, as in
    // Cargo: a member writing `shared = { path = "../shared", features = ["x"] }` keeps its
    // own default features and takes no feature from the workspace entry.
    let merge_dep_map = |deps: &mut HashMap<String, TomlDependency>| {
        for (key, dep) in deps.iter_mut() {
            if !matches!(dep, TomlDependency::Detailed(d) if d.workspace == Some(true)) {
                continue;
            }
            let norm = key.replace('-', "_");
            if let Some(ws_dep) = ws
                .dependencies
                .get(key)
                .or_else(|| ws.dependencies.get(&norm))
            {
                match (dep, ws_dep) {
                    (TomlDependency::Detailed(ref mut d), TomlDependency::Detailed(ref ws_d)) => {
                        if d.version.is_none() {
                            d.version = ws_d.version.clone();
                        }
                        for (own, inherited) in [
                            (&mut d.git, &ws_d.git),
                            (&mut d.registry, &ws_d.registry),
                            (&mut d.branch, &ws_d.branch),
                            (&mut d.tag, &ws_d.tag),
                            (&mut d.rev, &ws_d.rev),
                        ] {
                            if own.is_none() {
                                own.clone_from(inherited);
                            }
                        }
                        if d.path.is_none() {
                            if let Some(ref p) = ws_d.path {
                                d.path = Some(
                                    super::planner_paths::normalize_lexically(&ws_root.join(p))
                                        .to_string_lossy()
                                        .to_string(),
                                );
                            }
                        }
                        if let Some(ref ws_feats) = ws_d.features {
                            let mut combined = d.features.clone().unwrap_or_default();
                            for f in ws_feats {
                                if !combined.contains(f) {
                                    combined.push(f.clone());
                                }
                            }
                            d.features = Some(combined);
                        }
                        // Cargo's `inner_dependency_inherit_with`: a member can turn default
                        // features on (`true` over the workspace's `false`), and off only
                        // from edition 2024.
                        d.default_features = match d.default_features {
                            Some(true) => Some(true),
                            Some(false) if member_can_disable_defaults => Some(false),
                            _ => ws_d.default_features,
                        };
                        if d.package_name.is_none() {
                            d.package_name = ws_d.package_name.clone();
                        }
                    }
                    (TomlDependency::Detailed(ref mut d), TomlDependency::Simple(s)) => {
                        if d.version.is_none() {
                            d.version = Some(s.clone());
                        }
                        // `dep = "1"` in the workspace keeps default features on.
                        if d.default_features == Some(false) && !member_can_disable_defaults {
                            d.default_features = None;
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    merge_dep_map(&mut manifest.dependencies);
    merge_dep_map(&mut manifest.build_dependencies);
    merge_dep_map(&mut manifest.dev_dependencies);
    for target in manifest.target.values_mut() {
        merge_dep_map(&mut target.dependencies);
        merge_dep_map(&mut target.build_dependencies);
        merge_dep_map(&mut target.dev_dependencies);
    }

    if let Some(ref ws_lints) = ws.lints {
        let should_inherit = match manifest.lints {
            Some(ref l) => {
                if let Some(tbl) = l.as_table() {
                    tbl.get("workspace").and_then(|v| v.as_bool()) == Some(true)
                } else {
                    false
                }
            }
            None => false,
        };
        if should_inherit {
            manifest.lints = Some(ws_lints.clone());
        }
    }

    if manifest.lints.is_none() {
        if let Some(ref ws) = manifest.workspace {
            if let Some(ref ws_lints) = ws.lints {
                manifest.lints = Some(ws_lints.clone());
            }
        }
    }
}

/// Extracts `--check-cfg` condition strings from Cargo `[lints.rust.unexpected_cfgs.check-cfg]`.
pub fn extract_check_cfg_from_lints(lints_val: &toml::Value) -> Vec<String> {
    let mut check_cfgs = Vec::new();
    let Some(tbl) = lints_val.as_table() else {
        return check_cfgs;
    };
    for (_tool_name, tool_val) in tbl {
        let Some(tool_tbl) = tool_val.as_table() else {
            continue;
        };
        for (_lint_name, lint_val) in tool_tbl {
            let Some(l_tbl) = lint_val.as_table() else {
                continue;
            };
            let cfg_arr = l_tbl.get("check-cfg").or_else(|| l_tbl.get("check_cfg"));
            if let Some(toml::Value::Array(arr)) = cfg_arr {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        check_cfgs.push(s.to_string());
                    }
                }
            }
        }
    }
    check_cfgs
}

/// Extracts rustc CLI lint flags (`-A`, `-W`, `-D`, `-F`) from Cargo `[lints]` configuration.
pub fn extract_lint_flags_from_lints(lints_val: &toml::Value) -> Vec<String> {
    // Cargo passes the flags in ascending `priority` (then name): a group such as
    // `clippy::restriction = { level = "warn", priority = -2 }` goes first and the lints a
    // manifest allows at priority 0 win over it. Emitted in table order, the group came
    // last and re-enabled everything hyper allows: 3 889 clippy warnings against Cargo's 3.
    let mut ordered: Vec<(i64, String, String)> = Vec::new();
    let Some(tbl) = lints_val.as_table() else {
        return Vec::new();
    };
    for (tool_name, tool_val) in tbl {
        // `[lints.cargo]` configures Cargo's own (unstable) lints; rustc has no `cargo`
        // lint tool and rejects `-A cargo::…` with E0602, so Cargo never forwards them.
        if tool_name == "cargo" {
            continue;
        }
        let Some(tool_tbl) = tool_val.as_table() else {
            continue;
        };
        for (lint_name, lint_val) in tool_tbl {
            let priority = lint_val
                .as_table()
                .and_then(|t| t.get("priority"))
                .and_then(|v| v.as_integer())
                .unwrap_or(0);
            let level = if let Some(s) = lint_val.as_str() {
                Some(s)
            } else if let Some(l_tbl) = lint_val.as_table() {
                l_tbl.get("level").and_then(|v| v.as_str())
            } else {
                None
            };
            let flag = match level {
                Some("allow") => Some("-A"),
                Some("warn") => Some("-W"),
                Some("deny") => Some("-D"),
                Some("forbid") => Some("-F"),
                _ => None,
            };
            if let Some(f) = flag {
                let clean_name = lint_name.replace('-', "_");
                let full_name = if tool_name == "rust" {
                    clean_name
                } else {
                    format!("{}::{}", tool_name, clean_name)
                };
                ordered.push((priority, full_name.clone(), format!("{}{}", f, full_name)));
            }
        }
    }
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ordered.into_iter().map(|(_, _, flag)| flag).collect()
}

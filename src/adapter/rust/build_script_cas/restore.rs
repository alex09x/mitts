// Mitts Build — restore a matching build script output.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{remap_out_dir, touch_last_used_throttled, BuildScriptDirectives};
use crate::adapter::rust::manifest::CargoToml;
use std::fs;
use std::path::Path;

#[allow(clippy::too_many_arguments)]
pub fn try_restore_build_script_cas(
    cas_artifacts_dir: Option<&Path>,
    build_key: &str,
    pkg_dir: &Path,
    env_dir: &Path,
    pkg_toml: &CargoToml,
    profile_name: &str,
    clean_crate: &str,
    out_dir: Option<&Path>,
) -> Option<BuildScriptDirectives> {
    let artifacts_dir = cas_artifacts_dir?;
    let cas_root = artifacts_dir.parent().unwrap_or(artifacts_dir);
    let paths = super::paths::ScriptPaths::new(cas_root, build_key);
    let script_cas_dir = &paths.dir;

    if !script_cas_dir.is_dir() {
        return None;
    }

    let entries = fs::read_dir(script_cas_dir).ok()?;
    for entry in entries.flatten() {
        let entry_dir = entry.path();
        let file_name = entry_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.starts_with('.') || !entry_dir.is_dir() || !paths.matches(&entry_dir, None) {
            continue;
        }
        let meta_file = entry_dir.join("meta.toml");
        let mut cached_out_dir = entry_dir
            .join(profile_name)
            .join("build")
            .join(clean_crate)
            .join("out");
        if !cached_out_dir.is_dir() {
            cached_out_dir = entry_dir.join("out");
        }
        if !meta_file.is_file() {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&meta_file) {
            if let Ok(mut directives) = toml::from_str::<BuildScriptDirectives>(&content) {
                if directives.settle_in(pkg_dir) && directives.is_fresh(pkg_dir, env_dir) {
                    touch_last_used_throttled(&entry_dir);
                    // An entry saved under another profile directory (`release` for a
                    // `--profile ci` that inherits it with the same settings) keeps OUT_DIR
                    // where it was saved: meta.toml records it inside the entry.
                    let recorded = directives
                        .out_dir
                        .clone()
                        .filter(|p| p.starts_with(&entry_dir) && p.is_dir());
                    let persistent_out = if cached_out_dir.is_dir() {
                        cached_out_dir
                    } else if let Some(recorded) = recorded {
                        recorded
                    } else if let Some(od) = out_dir {
                        od.to_path_buf()
                    } else {
                        cached_out_dir
                    };
                    let persistent_str = persistent_out.to_string_lossy().to_string();
                    if let Some(prev) = directives
                        .out_dir
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string())
                    {
                        remap_out_dir(&mut directives, &prev, &persistent_str);
                    }
                    directives.out_dir = Some(persistent_out);
                    directives.links = pkg_toml.package.as_ref().and_then(|p| p.links.clone());
                    return Some(directives);
                }
            }
        }
    }

    None
}

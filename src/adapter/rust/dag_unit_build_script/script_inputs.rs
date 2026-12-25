/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::core::build_env::{recorded, PACKAGE_VARS};
use crate::core::hash::Sha256;
use std::collections::HashMap;
use std::path::Path;

/// Reads the build script's dep-info: every source file its compilation read, keyed
/// relative to the package when inside it, and every `env!` variable that mitts does
/// not set itself (those are already part of the build key), as the compile saw it
/// (`[env]` of `env_dir`'s configs, then the environment). `None` when any input cannot be
/// resolved and hashed.
pub fn collect_script_inputs(
    d_path: &Path,
    pkg_dir: &Path,
    env_dir: &Path,
    extra_env: Option<&HashMap<String, String>>,
) -> Option<HashMap<String, String>> {
    let parsed = crate::adapter::rust::dep_info::parse_dep_info_full(d_path, None).ok()?;
    let ws_root = crate::adapter::rust::compiler::find_workspace_root(pkg_dir);
    let mut inputs = HashMap::new();
    for file in parsed.files {
        let p = [file.clone(), pkg_dir.join(&file), ws_root.join(&file)]
            .into_iter()
            .find(|p| p.is_absolute() && p.is_file())?;
        let key = p
            .strip_prefix(pkg_dir)
            .unwrap_or(&p)
            .to_string_lossy()
            .to_string();
        inputs.insert(key, Sha256::digest_file(&p).ok()?);
    }
    for (var, _) in parsed.env_deps {
        let is_set = PACKAGE_VARS.contains(&var.as_str())
            || [
                "CARGO_CRATE_NAME",
                "CARGO_MANIFEST_DIR",
                "CARGO_MANIFEST_PATH",
            ]
            .contains(&&*var);
        if is_set || extra_env.is_some_and(|env| env.contains_key(&var)) {
            continue;
        }
        let value = crate::adapter::rust::cargo_config::config_env_lookup(env_dir, &var);
        inputs.insert(format!("env:{var}"), recorded(value.as_deref()));
    }
    Some(inputs)
}

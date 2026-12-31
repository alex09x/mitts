/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Package README selection, including a member's `readme.workspace = true`.
use std::path::Path;
use toml::Value;

pub(crate) fn default_name(dir: &Path) -> Option<&'static str> {
    ["README.md", "README.txt", "README"]
        .into_iter()
        .find(|name| dir.join(name).is_file())
}

/// Only an omitted field triggers discovery. An explicit false disables inheritance,
/// and true names README.md even when that file is missing.
pub(crate) fn inherited(dir: &Path, root: &Path, declared: Option<&Value>) -> Option<String> {
    let path = match declared {
        None => default_name(root)?,
        Some(Value::Boolean(true)) => "README.md",
        Some(Value::String(path)) => path,
        _ => return None,
    };
    Some(super::from_package(dir, root, path))
}

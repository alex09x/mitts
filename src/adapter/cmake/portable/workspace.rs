// Mitts Build — portable path mapping for multi-project source trees.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use anyhow::{ensure, Context, Result};
use std::path::Path;

pub(super) fn source_root(source: &str) -> Result<String> {
    let Some(root) = std::env::var_os("MITTS_CMAKE_SOURCE_ROOT") else {
        return Ok(source.to_owned());
    };
    let root = Path::new(&root);
    ensure!(
        root.is_absolute(),
        "MITTS_CMAKE_SOURCE_ROOT must be absolute"
    );
    let root = root
        .canonicalize()
        .context("invalid MITTS_CMAKE_SOURCE_ROOT")?;
    ensure!(
        root.parent().is_some() && root.is_dir() && Path::new(source).starts_with(&root),
        "MITTS_CMAKE_SOURCE_ROOT must contain the CMake project and cannot be /"
    );
    Ok(root.to_str().context("non-UTF-8 source root")?.to_owned())
}

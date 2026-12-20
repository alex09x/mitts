// Mitts Build — paths of the active Rust test toolchain.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use mitts::core::cache_namespace::Namespace;
use std::path::{Path, PathBuf};

/// Resolve the expected native Rust partition independently of existing files.
pub fn rust_cache(root: impl AsRef<Path>) -> PathBuf {
    let tool = mitts::adapter::RustAdapter::detect_toolchain().unwrap();
    Namespace::for_version(tool.target_triple.as_deref().unwrap(), &tool.version)
        .path(root.as_ref())
}

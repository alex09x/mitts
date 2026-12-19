/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where rustc runs and how it is given the crate root, as Cargo's `path_args` does: a
//! workspace member runs in the workspace root and gets its crate root relative to it
//! (`tests/demo.rs`); everything else gets an absolute path. Clippy relies on that: its
//! integration-test lints check `path.starts_with("tests")` (#348).

use super::RustcInvocation;
use std::path::{Path, PathBuf};

/// The working directory of the unit's rustc.
pub(crate) fn working_dir(inv: &RustcInvocation, pkg_dir: &Path) -> PathBuf {
    let cwd = if inv.unit.is_workspace {
        super::find_workspace_root(&inv.unit.manifest_path)
    } else if pkg_dir.is_dir() {
        pkg_dir.to_path_buf()
    } else {
        inv.out_dir.to_path_buf()
    };
    if super::super::inputs::is_immutable_package_dir(pkg_dir, inv.unit.is_workspace) {
        cwd
    } else {
        super::super::compiler_remap::coverage_working_dir(inv).unwrap_or(cwd)
    }
}

/// The crate root as rustc gets it.
pub(crate) fn rustc_input(src: &Path, cwd: &Path, is_workspace: bool) -> PathBuf {
    if is_workspace {
        if let Ok(relative) = src.strip_prefix(cwd) {
            if !relative.as_os_str().is_empty() {
                return relative.to_path_buf();
            }
        }
    }
    src.to_path_buf()
}

#[cfg(all(test, unix))]
mod tests {
    use super::rustc_input;
    use std::path::Path;

    #[test]
    fn members_get_their_crate_root_relative_to_the_workspace() {
        let root = Path::new("/w");
        assert_eq!(
            rustc_input(Path::new("/w/tests/demo.rs"), root, true),
            Path::new("tests/demo.rs")
        );
        assert_eq!(
            rustc_input(Path::new("/w/crates/a/src/lib.rs"), root, true),
            Path::new("crates/a/src/lib.rs")
        );
        // Outside the workspace root, or not a member: absolute, as under Cargo.
        assert_eq!(
            rustc_input(Path::new("/elsewhere/src/lib.rs"), root, true),
            Path::new("/elsewhere/src/lib.rs")
        );
        assert_eq!(
            rustc_input(Path::new("/w/vendor/x/src/lib.rs"), root, false),
            Path::new("/w/vendor/x/src/lib.rs")
        );
    }
}

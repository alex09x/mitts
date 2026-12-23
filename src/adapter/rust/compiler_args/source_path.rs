/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where rustc runs and how it is given the crate root, as Cargo's `path_args` does: for a
//! package in the directory of the workspace it runs in the workspace root and gets the crate
//! root relative to it (`tests/demo.rs`); everything else gets an absolute path. Clippy relies
//! on that: its integration-test lints check `path.starts_with("tests")` (#348). So does
//! `file!()`: a panic names the file as it was given.

use super::RustcInvocation;
use crate::adapter::rust::types::PlannedCompilationUnit;
use std::path::{Path, PathBuf};

/// The root of the workspace that is built, when the package lies in its directory. It need not
/// be a member (`exclude`). A published package in there (`cargo vendor`) does not count: what
/// is built of it is used in other places too.
pub(crate) fn workspace_around(unit: &PlannedCompilationUnit) -> Option<PathBuf> {
    let root = super::find_workspace_root(&unit.manifest_path);
    if unit.is_workspace {
        return Some(root);
    }
    let dir = unit.manifest_path.parent()?;
    let is_inside = unit.workspace_root.as_ref() == Some(&root) && dir.starts_with(&root);
    let is_published = super::super::inputs::is_immutable_package_dir(dir, false);
    (is_inside && !is_published).then_some(root)
}

/// Whether the package lies outside the directory of the workspace that is built, where Cargo
/// names files by their whole paths.
pub(crate) fn is_elsewhere(unit: &PlannedCompilationUnit) -> bool {
    let (Some(root), Some(dir)) = (&unit.workspace_root, unit.manifest_path.parent()) else {
        return false;
    };
    !unit.is_workspace && !dir.starts_with(root)
}

/// The part of the key that says how the files of a package that is no member are named, given
/// that what is built of it `stays` in the target directory.
pub(crate) fn key_flag(unit: &PlannedCompilationUnit, stays: bool) -> Option<&'static str> {
    if unit.is_workspace || !super::super::unit_inputs::is_mutable_unit(unit) {
        None
    } else if stays && is_elsewhere(unit) {
        Some("SOURCE_PATHS=whole")
    } else {
        workspace_around(unit).map(|_| "SOURCE_PATHS=in-workspace")
    }
}

/// The working directory of the unit's rustc.
pub(crate) fn working_dir(inv: &RustcInvocation, pkg_dir: &Path) -> PathBuf {
    let cwd = if let Some(root) = workspace_around(inv.unit) {
        root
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

/// The crate root as rustc gets it, `in_workspace` when `cwd` is the workspace root.
pub(crate) fn rustc_input(src: &Path, cwd: &Path, in_workspace: bool) -> PathBuf {
    if in_workspace {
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

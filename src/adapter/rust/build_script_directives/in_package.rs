/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Watched files of a package that does not change (issue 435).
//!
//! The script of `aws-lc-sys` watches 2,300 files of its own package. They were looked at in
//! every command, one after the other. Cargo takes everything in its home directory for
//! unchanged. Mitts does the same for a package that it knows to be as it was published: an
//! edited copy in Cargo's registry is none (`cargo_registry_copy`).

use std::path::{Component, Path};

/// In place of the digest of a watched file: it was one of such a package.
pub(crate) const IN_PACKAGE: &str = "<package>";

/// The files a script may name in the package that lies in `package`.
pub(crate) struct Package<'a> {
    dir: &'a Path,
    is_fixed: bool,
}

impl<'a> Package<'a> {
    pub(crate) fn new(dir: &'a Path, is_workspace: bool) -> Self {
        let is_fixed = crate::adapter::rust::inputs::is_immutable_package_dir(dir, is_workspace);
        Self { dir, is_fixed }
    }

    /// Whether `file`, relative to the package or with its whole path, cannot have changed.
    pub(crate) fn has_unchanged(&self, file: &str) -> bool {
        let file = Path::new(file);
        let inside = match file.is_absolute() {
            true => file.strip_prefix(self.dir).ok(),
            false => Some(file),
        };
        let leads_out = |file: &Path| file.components().any(|part| part == Component::ParentDir);
        self.is_fixed && inside.is_some_and(|file| !leads_out(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_a_published_package_are_unchanged() {
        let dir = std::env::temp_dir().join("foo-0.1.0");
        let package = |is_fixed| Package {
            dir: &dir,
            is_fixed,
        };
        let name = |file: &str| dir.join(file).display().to_string();
        for file in ["src/a.c".to_string(), ".".into(), name("include"), name("")] {
            assert!(package(true).has_unchanged(&file), "{file}");
            assert!(!package(false).has_unchanged(&file), "{file}");
        }
        let beside = std::env::temp_dir().join("foo-0.1.01");
        for file in ["../bar/a.c".to_string(), beside.display().to_string()] {
            assert!(!package(true).has_unchanged(&file), "{file}");
        }
    }
}

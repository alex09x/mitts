/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The copies that a target directory was built with (issue 435).
//!
//! To see whether somebody has edited a copy, every file in it is looked at: 15,000 files for
//! a project with 230 dependencies, in each command. Cargo looks at none of them: an edited
//! package is compiled when it has not been yet, in a new target directory or after it has
//! failed. Mitts now does the same. After a build that succeeded the copies are written down
//! here, and the next one in the same target directory does not walk through them. What goes
//! into the shared cache is still looked at ([`super::confirm`]).

use super::{stamp, CARGO_OK_MARKER};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const FILE: &str = ".mitts-registry-copies";
const HEADER: &str = "mitts-registry-copies 1";

/// The copies and when each was unpacked: the marker and the directory itself.
pub(super) type Copies = BTreeMap<PathBuf, (u128, u128)>;

/// The copies in the record of `target_dir`.
pub(super) fn load(target_dir: &Path) -> Copies {
    let text = fs::read_to_string(target_dir.join(FILE)).unwrap_or_default();
    let lines = text.strip_prefix(HEADER).unwrap_or_default().lines();
    let copy = |line: &str| {
        let mut parts = line.splitn(3, ' ');
        let mut number = || parts.next()?.parse().ok();
        let stamps = (number()?, number()?);
        Some((parts.next()?.into(), stamps))
    };
    lines.filter_map(copy).collect()
}

pub(super) fn save(target_dir: &Path, copies: &Copies) {
    let mut text = HEADER.to_string();
    for (dir, (marker, top)) in copies {
        if let Some(dir) = dir.to_str().filter(|dir| !dir.contains('\n')) {
            text += &format!("\n{marker} {top} {dir}");
        }
    }
    let file = target_dir.join(FILE);
    let new = file.with_extension(std::process::id().to_string());
    if fs::write(&new, text).is_err() || fs::rename(&new, &file).is_err() {
        let _ = fs::remove_file(&new);
    }
}

/// The next command in `target_dir` looks at every file again.
pub fn forget(target_dir: &Path) {
    let _ = fs::remove_file(target_dir.join(FILE));
}

/// When `dir` was unpacked, `None` if it is no finished copy.
pub(super) fn stamps(dir: &Path) -> Option<(u128, u128)> {
    let marker = fs::metadata(dir.join(CARGO_OK_MARKER)).ok()?;
    let top = fs::symlink_metadata(dir).ok()?;
    Some((stamp(&marker), stamp(&top)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_read_back() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("a copy-0.1.0");
        fs::create_dir(&dir).unwrap();
        assert_eq!(stamps(&dir), None);
        fs::write(dir.join(CARGO_OK_MARKER), "").unwrap();
        let copies = Copies::from([(dir.clone(), stamps(&dir).unwrap())]);
        save(temp.path(), &copies);
        assert_eq!(load(temp.path()), copies);
        forget(temp.path());
        assert!(load(temp.path()).is_empty());
        fs::write(temp.path().join(FILE), "other 1\n1 2 /a").unwrap();
        assert!(load(temp.path()).is_empty());
    }
}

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

pub(super) type Copies = BTreeMap<PathBuf, Copy>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Copy {
    /// When it was unpacked: the marker and the directory itself.
    pub stamps: (u128, u128),
    /// Something was built with it. The others are in the lockfile, for another system for one:
    /// they are looked at when a build needs them for the first time.
    pub is_used: bool,
}

/// The copies in the record of `target_dir`.
pub(super) fn load(target_dir: &Path) -> Copies {
    let text = fs::read_to_string(target_dir.join(FILE)).unwrap_or_default();
    let lines = text.strip_prefix(HEADER).unwrap_or_default().lines();
    let copy = |line: &str| {
        let mut parts = line.splitn(4, ' ');
        let is_used = parts.next()? == "1";
        let mut number = || parts.next()?.parse().ok();
        let stamps = (number()?, number()?);
        Some((parts.next()?.into(), Copy { stamps, is_used }))
    };
    lines.filter_map(copy).collect()
}

pub(super) fn save(target_dir: &Path, copies: &Copies) {
    let mut text = HEADER.to_string();
    for (dir, copy) in copies {
        if let Some(dir) = dir.to_str().filter(|dir| !dir.contains('\n')) {
            let (marker, top) = copy.stamps;
            text += &format!("\n{} {marker} {top} {dir}", u8::from(copy.is_used));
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
        let copy = |is_used| Copy {
            stamps: stamps(&dir).unwrap(),
            is_used,
        };
        let copies = Copies::from([(dir.clone(), copy(true)), ("/b".into(), copy(false))]);
        save(temp.path(), &copies);
        assert_eq!(load(temp.path()), copies);
        forget(temp.path());
        assert!(load(temp.path()).is_empty());
        fs::write(temp.path().join(FILE), "other 1\n1 1 2 /a").unwrap();
        assert!(load(temp.path()).is_empty());
    }
}

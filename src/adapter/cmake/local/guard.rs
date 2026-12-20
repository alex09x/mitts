// Mitts Build — skip per-file absence checks while their directories are unchanged.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A verified plan names thousands of paths where GCC looked for a header
//! and found nothing, and every header must still be reached without a
//! symlink. Checking each path costs most of a no-op build. Creating,
//! renaming or replacing an entry changes the mtime, ctime or inode of the
//! directory that holds it, so the plan records the stamps of those
//! directories once the full check has passed and later compares only them.
//! Stamps newer than the margin are never recorded: file systems use a
//! coarse clock, and a change in the same tick could keep the old time.

use super::super::hasher::Stamp;
use super::super::portable::Roots;
use super::super::{direct, freshness};
use super::Snapshot;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MARGIN_NS: i128 = 100_000_000;

pub(super) type Guard = Vec<(PathBuf, Option<Stamp>)>;

pub(super) fn full_check(snapshot: &Snapshot, roots: &Roots) -> Option<()> {
    snapshot.search.valid(roots)?;
    for header in &snapshot.canonical {
        let path = PathBuf::from(direct::expand(roots, header)?);
        if path.canonicalize().ok()? != path {
            return None;
        }
    }
    Some(())
}

/// Cheap check, valid only while `holds` is true; otherwise run `full_check`.
pub(super) fn holds(snapshot: &Snapshot, roots: &Roots) -> bool {
    let Some(guard) = &snapshot.guard else {
        return false;
    };
    cfg!(target_os = "linux")
        && roots_canonical(roots)
        && snapshot.search.present(roots).is_some()
        && guard
            .iter()
            .all(|(dir, stamp)| Stamp::of_dir(dir).as_ref() == Some(stamp))
}

/// Record the guard after a full check, if every directory is old enough
/// and nothing changed while checking. Otherwise leave none.
pub(super) fn seal(snapshot: &mut Snapshot, roots: &Roots) {
    snapshot.guard = None;
    if !cfg!(target_os = "linux") || !roots_canonical(roots) {
        return;
    }
    let Some(dirs) = directories(snapshot, roots) else {
        return;
    };
    let limit = freshness::nanos(std::time::SystemTime::now()) - MARGIN_NS;
    let Some(first) = stamps(&dirs) else {
        return;
    };
    let fresh = first
        .iter()
        .filter_map(|(_, s)| s.as_ref())
        .any(|s| s.mtime_ns >= limit || s.ctime_ns >= limit);
    if fresh || full_check(snapshot, roots).is_none() {
        return;
    }
    if stamps(&dirs).as_ref() == Some(&first) {
        snapshot.guard = Some(first);
    }
}

fn stamps(dirs: &BTreeSet<PathBuf>) -> Option<Guard> {
    dirs.iter()
        .map(|dir| Some((dir.clone(), Stamp::of_dir(dir)?)))
        .collect()
}

pub(in crate::adapter::cmake) fn roots_canonical(roots: &Roots) -> bool {
    roots.roots.iter().all(|(root, _)| {
        let root = Path::new(root.trim_end_matches('/'));
        root.canonicalize().is_ok_and(|real| real == root)
    })
}

fn directories(snapshot: &Snapshot, roots: &Roots) -> Option<BTreeSet<PathBuf>> {
    search_directories(&snapshot.search.missing, &snapshot.canonical, roots)
}

/// The parent of every missing path, and every directory between a checked
/// header and the checkout root that contains it. Names are search names
/// (`/mitts/src/...`, `external:...`); external headers need no ancestors.
pub(in crate::adapter::cmake) fn search_directories<'a>(
    missing: impl IntoIterator<Item = &'a String>,
    headers: impl IntoIterator<Item = &'a String>,
    roots: &Roots,
) -> Option<BTreeSet<PathBuf>> {
    let mut dirs = BTreeSet::new();
    for name in missing {
        let real = direct::expand(roots, name)?;
        dirs.insert(Path::new(&real).parent()?.to_path_buf());
    }
    let tops: Vec<_> = roots
        .roots
        .iter()
        .map(|(root, _)| PathBuf::from(root.trim_end_matches('/')))
        .collect();
    for header in headers {
        if header.starts_with("external:") {
            continue;
        }
        let real = PathBuf::from(direct::expand(roots, header)?);
        let top = tops
            .iter()
            .filter(|top| real.starts_with(top))
            .max_by_key(|top| top.as_os_str().len())?;
        let mut dir = real.parent()?;
        loop {
            dirs.insert(dir.to_path_buf());
            if dir == top {
                break;
            }
            dir = dir.parent()?;
        }
    }
    Some(dirs)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_new_entry_in_a_recorded_directory_breaks_the_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("include");
        std::fs::create_dir(&dir).unwrap();
        let absent = tmp.path().join("absent");
        let set: BTreeSet<_> = [dir.clone(), absent.clone()].into_iter().collect();
        let guard = stamps(&set).unwrap();
        assert_eq!(stamps(&set).unwrap(), guard);
        // Wait past the coarse clock so the change gets a new time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("value.h"), b"").unwrap();
        assert_ne!(stamps(&set).unwrap(), guard);
        let guard = stamps(&set).unwrap();
        std::fs::create_dir(&absent).unwrap();
        assert_ne!(stamps(&set).unwrap(), guard);
        std::fs::remove_dir(&absent).unwrap();
        std::os::unix::fs::symlink(&dir, &absent).unwrap();
        assert!(stamps(&set).is_none());
    }
}

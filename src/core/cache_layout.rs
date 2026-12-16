// Mitts Build — hash paths shared by local caches and S3.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Three levels, one byte per level. Never slice an unvalidated UTF-8 string.
pub(crate) fn levels(hash: &str) -> Option<[&str; 3]> {
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| [&hash[..2], &hash[2..4], &hash[4..6]])
}

/// Existing flat entries keep their path until eviction. A lookup creates nothing.
/// Callers supply a digest or an already sanitized file stem.
pub(crate) fn path(root: &Path, name: &str, suffix: &str) -> PathBuf {
    let leaf = format!("{name}{suffix}");
    let flat = root.join(&leaf);
    let Some([a, b, c]) = levels(name) else {
        return flat;
    };
    let nested = root.join(a).join(b).join(c).join(leaf);
    if !nested.exists() && flat.is_file() {
        flat
    } else {
        nested
    }
}

pub(crate) fn prepare(file: &Path) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Only prune the three validated components. Never remove the store root, a
/// nonempty directory or an ancestor of a flat entry.
pub(crate) fn trim(root: &Path, file: &Path) {
    let Some(leaf) = file.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let Some([a, b, c]) = levels(leaf.split('.').next().unwrap_or_default()) else {
        return;
    };
    let mut dir = root.join(a).join(b).join(c);
    if file.parent() != Some(&dir) {
        return;
    }
    for _ in 0..3 {
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        dir.pop();
    }
}

/// Visit flat files and matching three-level shards, never following symlinks
/// or entering sibling stores like ac/manifests. Keep at most four directories open.
pub fn entries(
    root: impl AsRef<Path>,
) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    scan(root.as_ref(), false)
}

/// Only an exclusive GC may reclaim empty directories left by an earlier
/// eviction under a build lease. Check them during the scan, closing each
/// directory before removing it. A child that still exists keeps its parent.
pub(crate) fn scan(
    root: &Path,
    reclaim: bool,
) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    let mut stack = vec![(fs::read_dir(root)?, false)];
    let mut current = root.to_owned();
    let mut prefix = String::with_capacity(6);
    Ok(std::iter::from_fn(move || loop {
        let Some(next) = stack.last_mut()?.0.next() else {
            let (dir, occupied) = stack.pop()?;
            drop(dir);
            let parent = stack.last_mut()?;
            if reclaim {
                parent.1 |= occupied || fs::remove_dir(&current).is_err();
                current.pop();
            }
            prefix.truncate(prefix.len().saturating_sub(2));
            continue;
        };
        let entry = match next {
            Ok(e) => e,
            Err(e) => return Some(Err(e)),
        };
        let ty = match entry.file_type() {
            Ok(t) => t,
            Err(e) => return Some(Err(e)),
        };
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if ty.is_file() {
            stack.last_mut()?.1 = true;
            let stem = s.split('.').next().unwrap_or_default();
            if prefix.is_empty()
                || (prefix.len() == 6 && stem.starts_with(&prefix) && levels(stem).is_some())
            {
                return Some(Ok(entry));
            }
        } else if ty.is_dir()
            && prefix.len() < 6
            && s.len() == 2
            && s.bytes().all(|b| b.is_ascii_hexdigit())
        {
            match fs::read_dir(entry.path()) {
                Ok(dir) => {
                    if reclaim {
                        current.push(s);
                    }
                    stack.push((dir, false));
                    prefix.push_str(s);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Some(Err(e)),
            }
        }
    }))
}

// Mitts Build — the directories GCC searched, and the names in them that matter.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A header that would shadow one in use must appear in a directory GCC
//! searched, and a header path that turns into a symlink changes a directory
//! on that path. Each such directory is recorded with the names that matter
//! in it: the ones GCC found absent, and the path components leading to the
//! headers it read. While the directory's stamp is unchanged none of them can
//! have changed. When it moved (an editor saving a file next to them through
//! a rename, say), only those names are checked again, not the whole build.
//! A directory too recent for its stamp to be trusted is always checked.

use super::super::direct;
use super::super::hasher::Stamp;
use super::super::local::SearchCover;
use super::super::portable::Roots;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::adapter::cmake) struct SearchedDir {
    dir: PathBuf,
    stamp: Option<Stamp>,
    always: bool,
    absent: Vec<String>,
    kept: Vec<String>,
}

impl SearchedDir {
    pub(in crate::adapter::cmake) fn holds(&self) -> bool {
        match Stamp::of_dir(&self.dir) {
            Some(stamp) if stamp == self.stamp && !self.always => true,
            Some(_) => self.names_hold(),
            None => false,
        }
    }

    fn names_hold(&self) -> bool {
        self.absent.iter().all(|name| {
            std::fs::metadata(self.dir.join(name))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }) && self.kept.iter().all(|name| {
            std::fs::symlink_metadata(self.dir.join(name))
                .is_ok_and(|m| !m.file_type().is_symlink())
        })
    }
}

type Names = BTreeMap<PathBuf, (BTreeSet<String>, BTreeSet<String>)>;

fn absent(names: &mut Names, path: &Path) -> Option<()> {
    let name = path.file_name()?.to_str()?.to_owned();
    names
        .entry(path.parent()?.to_path_buf())
        .or_default()
        .0
        .insert(name);
    Some(())
}

/// The searched directories of this build's validated searches, the raw
/// absent paths of local clock proofs, and the entries carried over for
/// edges this build trusted.
pub(in crate::adapter::cmake) fn collect(
    cover: &SearchCover,
    roots: &Roots,
    clock_absent: &[String],
    now: i128,
    racy_ns: i128,
) -> Option<Vec<SearchedDir>> {
    let mut names = Names::new();
    for name in &cover.missing {
        absent(&mut names, Path::new(&direct::expand(roots, name)?))?;
    }
    for raw in clock_absent {
        absent(&mut names, Path::new(raw))?;
    }
    let tops: Vec<_> = roots
        .roots
        .iter()
        .map(|(root, _)| PathBuf::from(root.trim_end_matches('/')))
        .collect();
    for header in cover.headers.iter().filter(|h| !h.starts_with("external:")) {
        let real = PathBuf::from(direct::expand(roots, header)?);
        let top = tops
            .iter()
            .filter(|top| real.starts_with(top))
            .max_by_key(|top| top.as_os_str().len())?;
        let mut child = real.as_path();
        while let Some(dir) = child.parent() {
            let name = child.file_name()?.to_str()?.to_owned();
            names.entry(dir.to_path_buf()).or_default().1.insert(name);
            if dir == top {
                break;
            }
            child = dir;
        }
    }
    for old in &cover.carried {
        let entry = names.entry(old.dir.clone()).or_default();
        entry.0.extend(old.absent.iter().cloned());
        entry.1.extend(old.kept.iter().cloned());
    }
    let mut dirs = Vec::with_capacity(names.len());
    for (dir, (absent, kept)) in names {
        let stamp = Stamp::of_dir(&dir)?;
        let always =
            stamp.is_some_and(|s| now - s.mtime_ns < racy_ns || now - s.ctime_ns < racy_ns);
        dirs.push(SearchedDir {
            dir,
            stamp,
            always,
            absent: absent.into_iter().collect(),
            kept: kept.into_iter().collect(),
        });
    }
    Some(dirs)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_moved_directory_is_checked_by_its_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("include");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("used.h"), b"").unwrap();
        let entry = SearchedDir {
            dir: dir.clone(),
            stamp: Stamp::of_dir(&dir).unwrap(),
            always: false,
            absent: vec!["shadow.h".into()],
            kept: vec!["used.h".into()],
        };
        assert!(entry.holds());
        // An unrelated file saved through a rename: the stamp moves, the
        // names still hold.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("tmp"), b"").unwrap();
        std::fs::rename(dir.join("tmp"), dir.join("other.cpp")).unwrap();
        assert!(entry.holds());
        std::fs::write(dir.join("shadow.h"), b"").unwrap();
        assert!(!entry.holds());
        std::fs::remove_file(dir.join("shadow.h")).unwrap();
        std::fs::remove_file(dir.join("used.h")).unwrap();
        std::os::unix::fs::symlink(dir.join("other.cpp"), dir.join("used.h")).unwrap();
        assert!(!entry.holds());
    }
}

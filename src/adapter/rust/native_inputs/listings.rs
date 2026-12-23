/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is in the library directories. With `-L` in the Rust flags every program asks for the same
//! files in the same directories, most of which are not there.

use super::records::is_settled;
use crate::core::watched;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct Listings(Mutex<HashMap<PathBuf, (String, Names)>>);

/// The names in a directory in small letters, or `None` when it could not be listed.
#[derive(Clone)]
pub(super) struct Names(Option<Arc<HashSet<String>>>);

impl Listings {
    /// Lists `dir` again only when it has changed. On Windows its times do not tell enough.
    pub(super) fn of(&self, dir: &Path) -> Names {
        let Some(metadata) = watched::metadata(dir) else {
            return Names(Some(Arc::default()));
        };
        let known = || super::lock(&self.0);
        if let Some((_, names)) = known().get(dir).filter(|(of, _)| *of == metadata) {
            return names.clone();
        }
        let small = |name: std::ffi::OsString| name.to_string_lossy().to_ascii_lowercase();
        let entries = std::fs::read_dir(dir).and_then(|entries| {
            let names = entries.map(|entry| entry.map(|entry| small(entry.file_name())));
            names.collect::<Result<HashSet<String>, _>>()
        });
        let names = Names(entries.ok().map(Arc::new));
        if cfg!(unix) && is_settled(dir) {
            known().insert(dir.to_path_buf(), (metadata, names.clone()));
        }
        names
    }
}

impl Names {
    /// `false` when `file` is certainly not there. Some file systems do not tell `Foo` from `foo`,
    /// or two spellings of `ö`, and `sub/foo` is not in the list.
    pub(super) fn may_have(&self, file: &str) -> bool {
        let Some(names) = &self.0 else {
            return true;
        };
        !file.is_ascii() || file.contains(['/', '\\']) || names.contains(&file.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_that_changes_is_listed_again() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("lib");
        let listings = Listings::default();
        let has = |file: &str| listings.of(&dir).may_have(file);
        assert!(!has("libfoo.a"));
        std::fs::create_dir(&dir).unwrap();
        for file in ["libfoo.a", "libbar.a"] {
            assert!(!has(file));
            std::fs::write(dir.join(file), "").unwrap();
            assert!(has(file), "{file}");
        }
        assert!(has("libFoo.a") && has("lib\u{f6}.a") && has("sub/libfoo.a"));
        std::fs::remove_file(dir.join("libfoo.a")).unwrap();
        assert!(!has("libfoo.a"));
        // As soon as nothing has been written there for a while, it is listed once.
        assert!(listings.0.lock().unwrap().is_empty());
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let times = std::fs::FileTimes::new().set_modified(old);
        if cfg!(unix) {
            let opened = std::fs::File::open(&dir).unwrap();
            opened.set_times(times).unwrap();
            assert!(has("libbar.a"));
            assert_eq!(listings.0.lock().unwrap().len(), 1);
            std::fs::remove_file(dir.join("libbar.a")).unwrap();
            assert!(!has("libbar.a"));
        }
    }
}

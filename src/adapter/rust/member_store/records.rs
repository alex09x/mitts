/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The small files that belong to a stored result: the manifest with its inputs, what its build
//! script said, and the mark that the checkout's path is in it.
//!
//! They are named after the keys under which the unit was looked for, which each version has of
//! its own. An entry does not name these keys, so nobody knew whose the files were, and every edit
//! left some behind for each crate that was compiled again.

use crate::core::action_cache::{safe_key_file_name, ActionCache};
use crate::core::cache_layout;
use crate::core::cas::ContentAddressedStore;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// `<key of the entry> <tab> <key of the unit> <tab> <key it was compiled under>`.
const FILE: &str = "records";

pub(super) struct Records<'a> {
    file: PathBuf,
    cas: &'a ContentAddressedStore,
    ac: &'a ActionCache,
    keys: BTreeMap<String, [String; 2]>,
    is_changed: bool,
}

impl<'a> Records<'a> {
    /// What earlier builds wrote down in the store `root`, and this one has noted.
    pub(super) fn load(root: &Path, cas: &'a ContentAddressedStore, ac: &'a ActionCache) -> Self {
        let file = root.join(FILE);
        let text = fs::read_to_string(&file).unwrap_or_default();
        let line = |line: &str| {
            let mut keys = line.split('\t').map(str::to_string);
            Some((keys.next()?, [keys.next()?, keys.next()?]))
        };
        let mut keys: BTreeMap<_, _> = text.lines().filter_map(line).collect();
        let noted = ac.unit_keys();
        let is_changed = noted.iter().any(|(entry, of)| keys.get(entry) != Some(of));
        keys.extend(noted);
        Self {
            file,
            cas,
            ac,
            keys,
            is_changed,
        }
    }

    /// The files of all entries.
    pub(super) fn files(&self) -> HashSet<PathBuf> {
        let files = self.keys.values().flat_map(|of| self.files_of(of));
        files.map(|(_, file)| file).collect()
    }

    /// The files, each with the directory of its kind.
    fn files_of(&self, [unit, compiled]: &[String; 2]) -> Vec<(PathBuf, PathBuf)> {
        let metadata = self.cas.root().join("metadata");
        let said = |key: &str| cache_layout::path(&metadata, &safe_key_file_name(key), ".toml");
        let marks = self.ac.root().join("ws_leak");
        let mark = crate::adapter::rust::dag_unit_publish::ws_leak_marker(self.ac.root(), unit);
        vec![
            (self.ac.manifest_dir(), self.ac.manifest_path(unit)),
            (marks, mark),
            (metadata.clone(), said(unit)),
            (metadata.clone(), said(compiled)),
        ]
    }

    /// Removes the files of the entries that are not among `stay`, and writes the rest down.
    pub(super) fn keep(mut self, stay: &HashSet<String>) {
        // A check's entry has the name of the build's with an end of its own.
        let stay: HashSet<&str> = stay
            .iter()
            .map(|key| key.strip_suffix(":check").unwrap_or(key))
            .collect();
        let keys = std::mem::take(&mut self.keys);
        let (kept, gone): (BTreeMap<_, _>, BTreeMap<_, _>) = keys
            .into_iter()
            .partition(|(entry, _)| stay.contains(entry.as_str()));
        self.keys = kept;
        let kept = self.files();
        for (root, file) in gone.values().flat_map(|of| self.files_of(of)) {
            if !kept.contains(&file) {
                remove(&root, &file);
            }
        }
        if !gone.is_empty() || self.is_changed {
            let line = |(entry, [unit, compiled]): (&String, &[String; 2])| {
                format!("{entry}\t{unit}\t{compiled}\n")
            };
            let _ = fs::write(&self.file, self.keys.iter().map(line).collect::<String>());
        }
    }
}

pub(super) fn remove(root: &Path, file: &Path) {
    if fs::remove_file(file).is_ok() {
        cache_layout::trim(root, file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_an_entry_go_with_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cas = ContentAddressedStore::new(root.join("cas")).unwrap();
        let open = || ActionCache::new(root.join("ac")).unwrap();
        let ac = open();
        // Two results of one unit share its manifest, as with two sets of inputs.
        let entries = [("a1", "a"), ("a2", "a"), ("b1", "b"), ("c1", "c")];
        for (entry, unit) in entries {
            ac.note_unit_keys(entry, unit, unit);
        }
        let files = |ac: &ActionCache, unit: &str| {
            let keys = [unit.to_string(), unit.to_string()];
            let files = Records::load(root, &cas, ac).files_of(&keys).into_iter();
            files.map(|(_, file)| file).collect::<Vec<_>>()
        };
        for file in ["a", "b", "c"].iter().flat_map(|unit| files(&ac, unit)) {
            cache_layout::prepare(&file).unwrap();
            fs::write(file, "").unwrap();
        }
        let are_there = |ac: &ActionCache| {
            let there = |unit: &&str| files(ac, unit).iter().all(|file| file.is_file());
            let gone = |unit: &&str| files(ac, unit).iter().all(|file| !file.exists());
            let units = ["a", "b", "c"].iter();
            assert!(units.clone().all(|unit| there(unit) || gone(unit)));
            units.copied().filter(there).collect::<Vec<_>>()
        };
        let keep = |ac: &ActionCache, stay: &[&str]| {
            let stay = stay.iter().map(|key| key.to_string()).collect();
            Records::load(root, &cas, ac).keep(&stay);
        };
        keep(&ac, &["a2", "b1:check", "c1"]);
        assert_eq!(are_there(&ac), ["a", "b", "c"]);
        // The next process knows the entries from the file.
        let ac = open();
        keep(&ac, &["c1"]);
        assert_eq!(are_there(&ac), ["c"]);
        assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "c1\tc\tc\n");
    }
}

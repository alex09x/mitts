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
use crate::core::action_manifest::ActionManifest;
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
        let mut is_changed = noted.iter().any(|(entry, of)| keys.get(entry) != Some(of));
        keys.extend(noted);
        for (entry, of) in ac.found_unit_keys() {
            is_changed |= !keys.contains_key(&entry);
            keys.entry(entry).or_insert(of);
        }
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

    /// The one of `entries` that is found for the unit under `unit`.
    fn living<'e>(&self, unit: &str, entries: &HashSet<&'e str>) -> Option<&'e str> {
        let manifest = ActionManifest::from_file(&self.ac.manifest_path(unit));
        let results = manifest.ok().flatten().map(|manifest| manifest.entries);
        let results = results.iter().flatten().map(|of| of.result_key.as_str());
        let names: HashSet<&str> = results.chain([unit]).collect();
        let is_of = |entry: &&&str| {
            let key = entry.split(":ws_leak:").next();
            names.contains(**entry) || key.is_some_and(|key| names.contains(key))
        };
        entries.iter().find(is_of).copied()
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
        // Another build may have published a result of the same unit and not have been able to
        // write it down: the files are that one's now.
        for of in gone.values() {
            if let Some(entry) = self.living(&of[0], &stay) {
                self.keys.entry(entry.to_string()).or_insert(of.clone());
            }
        }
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
            let text: String = self.keys.iter().map(line).collect();
            // A new file in its place, wherever a link there leads.
            let new = self.file.with_extension("new");
            let _ = fs::remove_file(&new);
            if fs::write(&new, text).is_ok() {
                let _ = fs::rename(&new, &self.file);
            }
        }
    }
}

/// Whether `dir`, one of a kind of files in the store, and the directory it is in are no links to
/// other places. Nothing is removed there.
pub(super) fn is_own(dir: &Path) -> bool {
    is_dir(dir) && dir.parent().is_some_and(is_dir)
}

fn is_dir(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|dir| dir.is_dir())
}

/// Removes `file`, which is in `root` or in the directories there by the first letters of its
/// name.
pub(super) fn remove(root: &Path, file: &Path) {
    let mut between = file.ancestors().skip(1).take_while(|dir| *dir != root);
    if is_own(root) && between.all(is_dir) && fs::remove_file(file).is_ok() {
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

    /// The build that published `new` could not write it down: another one used the store.
    #[test]
    fn a_result_that_was_not_written_down_keeps_the_files_of_its_unit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cas = ContentAddressedStore::new(root.join("cas")).unwrap();
        let open = || ActionCache::new(root.join("ac")).unwrap();
        let ac = open();
        ac.note_unit_keys("old", "unit", "compiled");
        let mut manifest = ActionManifest::default();
        for result in ["old", "new"] {
            let inputs = vec![(format!("ws:{result}"), String::new())];
            manifest.record_entry(inputs, result.to_string());
        }
        let file = ac.manifest_path("unit");
        cache_layout::prepare(&file).unwrap();
        manifest.save_atomic(&file, root).unwrap();
        let keep = |ac: &ActionCache, stay: &[&str]| {
            let stay = stay.iter().map(|key| key.to_string()).collect();
            Records::load(root, &cas, ac).keep(&stay);
            fs::read_to_string(root.join(FILE)).unwrap()
        };
        assert_eq!(keep(&ac, &["old"]), "old\tunit\tcompiled\n");
        let checkout = "new:ws_leak:1";
        let text = format!("{checkout}\tunit\tcompiled\n");
        assert_eq!(keep(&open(), &[checkout]), text);
        assert!(file.is_file());
        // A build that finds an entry knows less than the one that has compiled it.
        let ac = open();
        ac.note_found(checkout, "unit");
        ac.note_found("other", "another");
        let text = format!("{text}other\tanother\tanother\n");
        assert_eq!(keep(&ac, &[checkout, "other"]), text);
        assert_eq!(keep(&open(), &[]), "");
        assert!(!file.exists());
    }
}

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

use super::files;
use crate::core::action_cache::{safe_key_file_name, ActionCache};
use crate::core::action_manifest::ActionManifest;
use crate::core::cache_layout;
use crate::core::cas::ContentAddressedStore;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// `<key of the entry> <tab> <key of the unit> <tab> <key it was compiled under>`. An entry may
/// have more than one line: what was compiled under other keys is found for a unit too.
const FILE: &str = "records";

type Record = [String; 3];

pub(super) struct Records<'a> {
    file: PathBuf,
    cas: &'a ContentAddressedStore,
    ac: &'a ActionCache,
    records: BTreeSet<Record>,
    is_changed: bool,
}

impl<'a> Records<'a> {
    /// What earlier builds wrote down in the store `root`, and this one has noted.
    pub(super) fn load(root: &Path, cas: &'a ContentAddressedStore, ac: &'a ActionCache) -> Self {
        let file = root.join(FILE);
        let text = fs::read_to_string(&file).unwrap_or_default();
        let record = |line: &str| {
            let keys: Vec<String> = line.split('\t').map(str::to_string).collect();
            keys.try_into().ok()
        };
        let mut records: BTreeSet<Record> = text.lines().filter_map(record).collect();
        let before = records.len();
        let noted = ac.unit_keys().into_iter();
        records.extend(noted.map(|(entry, [unit, compiled])| [entry, unit, compiled]));
        let mut all = Self {
            file,
            cas,
            ac,
            is_changed: records.len() != before,
            records,
        };
        for (entry, unit) in ac.found_units() {
            all.add_found(&entry, &unit);
        }
        all
    }

    /// The files of all entries.
    pub(super) fn files(&self) -> HashSet<PathBuf> {
        let files = self.records.iter().flat_map(|of| self.files_of(of));
        files.map(|(_, file)| file).collect()
    }

    /// The files, each with the directory of its kind.
    fn files_of(&self, [entry, unit, compiled]: &Record) -> Vec<(PathBuf, PathBuf)> {
        let metadata = self.cas.root().join("metadata");
        let said = |key: &str| {
            let file = cache_layout::path(&metadata, &safe_key_file_name(key), ".toml");
            (metadata.clone(), file)
        };
        let marks = self.ac.root().join("ws_leak");
        let mark = crate::adapter::rust::dag_unit_publish::ws_leak_marker(self.ac.root(), unit);
        vec![
            (self.ac.manifest_dir(), self.ac.manifest_path(unit)),
            (marks, mark),
            said(unit),
            said(compiled),
            said(entry),
            said(without_checkout(entry)),
        ]
    }

    /// Adds the entries with the keys `living` that have no record, by what the manifests say. An
    /// older version of Mitts has written none.
    pub(super) fn complete(&mut self, living: &HashSet<String>) {
        let living = of_builds(living);
        for file in files::named_by_key(&self.ac.manifest_dir(), &[".json"]) {
            let Ok(Some(manifest)) = ActionManifest::from_file(&file) else {
                continue;
            };
            let unit = manifest.base_key;
            for entry in self.living(&unit, &living) {
                self.add_found(entry, &unit);
            }
        }
    }

    /// Who finds an entry does not know under which key it was compiled.
    fn add_found(&mut self, entry: &str, unit: &str) {
        let first = [entry, unit, ""].map(str::to_string);
        let known = self.records.range(first..).next();
        if !known.is_some_and(|of| of[0] == entry && of[1] == unit) {
            let record = [entry, unit, unit].map(str::to_string);
            self.is_changed |= self.records.insert(record);
        }
    }

    /// Those of `entries` that are found for the unit under `unit`.
    fn living<'e>(&self, unit: &str, entries: &HashSet<&'e str>) -> Vec<&'e str> {
        let manifest = ActionManifest::from_file(&self.ac.manifest_path(unit));
        let results = manifest.ok().flatten().map(|manifest| manifest.entries);
        let results = results.iter().flatten().map(|of| of.result_key.as_str());
        let names: HashSet<&str> = results.chain([unit]).collect();
        let is_of = |entry: &&str| names.contains(without_checkout(entry));
        entries.iter().copied().filter(is_of).collect()
    }

    /// Removes the files of the entries that are not among `stay`, and writes the rest down.
    pub(super) fn keep(mut self, stay: &HashSet<String>) {
        let stay = of_builds(stay);
        let (kept, gone): (BTreeSet<_>, BTreeSet<_>) = std::mem::take(&mut self.records)
            .into_iter()
            .partition(|of| stay.contains(of[0].as_str()));
        self.records = kept;
        // Another build may have published a result of the same unit and not have been able to
        // write it down: the files are that one's now.
        for [_, unit, compiled] in &gone {
            for entry in self.living(unit, &stay) {
                let record = [entry.to_string(), unit.clone(), compiled.clone()];
                self.records.insert(record);
            }
        }
        let kept = self.files();
        for (dir, file) in gone.iter().flat_map(|of| self.files_of(of)) {
            if !kept.contains(&file) {
                files::remove(&dir, &file);
            }
        }
        if !gone.is_empty() || self.is_changed {
            let lines = self.records.iter().map(|of| of.join("\t") + "\n");
            files::write(&self.file, &lines.collect::<String>());
        }
    }
}

/// The keys without the end that the entry of a check has beside that of a build.
fn of_builds(keys: &HashSet<String>) -> HashSet<&str> {
    let keys = keys.iter().map(String::as_str);
    keys.map(|key| key.strip_suffix(":check").unwrap_or(key))
        .collect()
}

/// The key without the checkout whose path is in what was compiled.
fn without_checkout(key: &str) -> &str {
    key.split_once(":ws_leak:").map_or(key, |(key, _)| key)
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
            let record = [unit; 3].map(str::to_string);
            let files = Records::load(root, &cas, ac).files_of(&record).into_iter();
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
        for is_found_first in [false, true] {
            files_of_a_lost_result(is_found_first);
        }
    }

    fn files_of_a_lost_result(is_found_first: bool) {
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
        let metadata = cas.root().join("metadata");
        let said = ["unit", "compiled"].map(|key| metadata.join(format!("{key}.toml")));
        cache_layout::prepare(&said[0]).unwrap();
        said.iter().for_each(|file| fs::write(file, "").unwrap());
        let are_there = || {
            [&file, &said[0], &said[1]]
                .iter()
                .all(|file| file.is_file())
        };
        assert_eq!(keep(&ac, &["old"]), "old\tunit\tcompiled\n");
        let checkout = "new:ws_leak:1";
        let line = |compiled: &str| format!("{checkout}\tunit\t{compiled}\n");
        if is_found_first {
            // A build that finds an entry knows less than the one that has compiled it.
            let ac = open();
            ac.note_found(checkout, "unit");
            let text = line("compiled") + &line("unit");
            assert_eq!(keep(&ac, &[checkout]), text);
        } else {
            assert_eq!(keep(&open(), &[checkout]), line("compiled"));
            let ac = open();
            ac.note_found(checkout, "unit");
            ac.note_found("other", "another");
            let text = line("compiled") + "other\tanother\tanother\n";
            assert_eq!(keep(&ac, &[checkout, "other"]), text);
        }
        assert!(are_there());
        assert_eq!(keep(&open(), &[]), "");
        assert!([&file, &said[0], &said[1]]
            .iter()
            .all(|file| !file.exists()));
    }
}

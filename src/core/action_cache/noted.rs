/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What this process has done with an [`ActionCache`]. A project's own store drops the versions
//! that it no longer uses, with all that belongs to them (`member_store`).

use super::ActionCache;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Shared by the clones of a cache.
#[derive(Clone, Debug, Default)]
pub(super) struct Noted(Arc<Mutex<Notes>>);

#[derive(Debug, Default)]
struct Notes {
    /// Keys that were found or published.
    used: HashSet<String>,
    /// For each published entry, under which key its unit is looked for, and under which one it
    /// was compiled: other files are named after them.
    unit_keys: BTreeMap<String, [String; 2]>,
    /// The same of entries that were only found. The build that has published them may not have
    /// been able to write it down.
    found: BTreeMap<String, [String; 2]>,
    /// The lock files that were asked for.
    locks: HashSet<PathBuf>,
}

impl Noted {
    fn notes(&self) -> MutexGuard<'_, Notes> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn is_used(&self, key: &str) {
        self.notes().used.insert(key.to_string());
    }

    pub(super) fn asks_for(&self, lock: &Path) {
        self.notes().locks.insert(lock.to_path_buf());
    }
}

impl ActionCache {
    /// The keys this process found ([`Self::get`]) or published ([`Self::put`]).
    pub fn used_keys(&self) -> HashSet<String> {
        self.noted.notes().used.clone()
    }

    /// The unit of the entry `entry` is looked for under `unit` and was compiled under `compiled`.
    pub fn note_unit_keys(&self, entry: &str, unit: &str, compiled: &str) {
        let keys = [unit.to_string(), compiled.to_string()];
        let entry = entry.to_string();
        self.noted.notes().unit_keys.insert(entry, keys);
    }

    pub fn unit_keys(&self) -> BTreeMap<String, [String; 2]> {
        self.noted.notes().unit_keys.clone()
    }

    /// The entry `entry` was found for the unit under `unit`.
    pub fn note_found(&self, entry: &str, unit: &str) {
        let keys = [unit.to_string(), unit.to_string()];
        self.noted.notes().found.insert(entry.to_string(), keys);
    }

    pub fn found_unit_keys(&self) -> BTreeMap<String, [String; 2]> {
        self.noted.notes().found.clone()
    }

    /// The lock files this process has asked for since it was asked the last time.
    pub fn take_locks(&self) -> HashSet<PathBuf> {
        std::mem::take(&mut self.noted.notes().locks)
    }
}

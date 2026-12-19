// Mitts Build — find C/C++ objects by their preprocessed code, as ccache's preprocessor mode.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The header-hash key misses whenever any included header changed, even in a
//! comment or an unused macro. On such a miss Mitts already preprocesses the
//! source (the probe). The object depends only on that text, its line markers
//! and the base key (command, build directory, compiler, environment), so a
//! result stored under them for another commit is the same object. A hit is
//! also recorded under the header-hash key so the next lookup needs no
//! preprocessing.

use super::cache::{self, Store};
use super::hasher::Hasher;
use super::job::Shared;
use super::ninja::Edge;
use super::preprocess::Probe;
use super::state::{output_stamps, EdgeRecord};
use crate::core::action_cache::ActionCacheEntry;
use crate::core::hash::Sha256;
use std::path::Path;

// The base names the build directory, so with --portable this key, like the
// object it finds, stays in this checkout.
fn key(base: &str, probe: &Probe) -> Option<String> {
    (!probe.clock_only)
        .then(|| Sha256::digest(format!("cmake-text-v1\n{base}\n{}", probe.text).as_bytes()))
}

pub(super) struct Hit {
    pub record: EdgeRecord,
    pub log: String,
}

pub(super) fn restore(
    shared: &Shared<'_>,
    edge: &Edge,
    base: &str,
    probe: &Probe,
    command: String,
    compile_us: Option<u64>,
) -> Option<Hit> {
    let (store, dir, hasher) = (shared.store?, shared.build_dir, shared.hasher);
    let text = key(base, probe)?;
    let entry = store.ac.get(&text).ok()??;
    let named = |rel: &str| {
        entry
            .outputs
            .iter()
            .any(|o| o.relative_path == Path::new(rel))
    };
    if entry.action_key != text
        || entry.exit_code != 0
        || !named(edge.outputs.first()?)
        || !entry
            .outputs
            .iter()
            .all(|o| store.cas.has_object(&o.cas_hash))
    {
        return None;
    }
    let (key, hashed) = cache::result_key(base, &probe.paths, dir, hasher)?;
    if !probe.stable(dir, &hashed) {
        return None;
    }
    cache::restore(store, &entry, dir, hasher).ok()?;
    let mut alias = entry.clone();
    alias.action_key = key.clone();
    if store.ac.put(&alias).is_ok() {
        let _ = store.ac.record_manifest_entry(base, hashed.clone(), &key);
    }
    Some(Hit {
        record: EdgeRecord {
            preprocessed: None,
            compile_us,
            command,
            key: Some(key),
            discovered: hashed,
            outputs: output_stamps(dir, &edge.outputs)?,
            input_time: None,
        },
        log: entry.stdout,
    })
}

/// After a compile, store its result under the text key too, provided no file
/// the probe read changed since the probe started (the compile ran later).
pub(super) fn publish(
    store: &Store,
    entry: &ActionCacheEntry,
    base: &str,
    probe: &Probe,
    dir: &Path,
    hasher: &Hasher,
) {
    let Some(text) = key(base, probe) else {
        return;
    };
    let Some((_, hashed)) = cache::result_key(base, &probe.paths, dir, hasher) else {
        return;
    };
    if !probe.stable(dir, &hashed) {
        return;
    }
    let mut alias = entry.clone();
    alias.action_key = text;
    let _ = store.ac.put(&alias);
}

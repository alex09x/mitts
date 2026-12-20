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

use super::cache;
use super::job::Shared;
use super::ninja::Edge;
use super::preprocess::{Probe, Proof};
use super::state::{output_stamps, EdgeRecord};
use crate::core::action_cache::ActionCacheEntry;
use crate::core::hash::Sha256;
use std::path::Path;

/// The two bases of one compile: `full` holds its inputs' content and keys
/// the header-hash result; `text` leaves the source out, since the
/// preprocessed text holds it, so a comment edit in the source still hits.
pub(super) struct Bases<'a> {
    pub full: &'a str,
    pub text: String,
}

// The bases name the build directory, so with --portable this key, like the
// object it finds, stays in this checkout.
fn key(bases: &Bases<'_>, probe: &Probe) -> Option<String> {
    (!probe.clock_only).then(|| {
        Sha256::digest(format!("cmake-text-v2\n{}\n{}", bases.text, probe.text).as_bytes())
    })
}

pub(super) struct Hit {
    pub record: EdgeRecord,
    pub log: String,
}

pub(super) fn restore(
    shared: &Shared<'_>,
    edge: &Edge,
    bases: &Bases<'_>,
    probe: &Probe,
    command: String,
    compile_us: Option<u64>,
) -> Option<Hit> {
    let (store, dir, hasher) = (shared.store?, shared.build_dir, shared.hasher);
    let base = bases.full;
    let text = key(bases, probe)?;
    let entry = super::remote::get(shared, edge, &text, false)?;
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
        super::remote::publish(shared, edge, &alias, false);
        let _ = store.ac.record_manifest_entry(base, hashed.clone(), &key);
    }
    Some(Hit {
        record: EdgeRecord {
            preprocessed: None,
            compile_us,
            command,
            key: Some(key),
            discovered: hashed.into(),
            outputs: output_stamps(dir, &edge.outputs)?,
            input_time: None,
        },
        log: entry.stdout,
    })
}

/// Use the real compile's already hashed inputs. Concurrent preprocessing
/// must have seen exactly that set, unchanged since both commands started.
pub(super) fn publish(
    shared: &Shared<'_>,
    entry: &ActionCacheEntry,
    bases: &Bases<'_>,
    probe: &Probe,
    edge: &Edge,
    inputs: &[(String, String)],
) -> Option<Proof> {
    let text = key(bases, probe)?;
    if !probe.stable(shared.build_dir, inputs) {
        return None;
    }
    // cache::publish records the primary output first, before the depfile.
    let object = entry.outputs.first()?.cas_hash.clone();
    let mut alias = entry.clone();
    alias.action_key = text;
    if shared.store?.ac.put(&alias).is_ok() {
        super::remote::publish(shared, edge, &alias, false);
    }
    Some(Proof {
        text: probe.text.clone(),
        object,
        diagnostics: !entry.stdout.is_empty(),
        local_clock: None,
    })
}

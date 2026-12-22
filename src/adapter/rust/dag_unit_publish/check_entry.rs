/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */
//! A library compiled by `mitts check` or `clippy` has only an `.rmeta`, and a build of the same
//! unit replaces its entry with one that has the `.rlib` too. The two `.rmeta` differ in bytes,
//! and dependents bind the bytes (`bind_interface_digest`): the next check in another checkout
//! or on another CI runner took the build's `.rmeta` and compiled the dependents that no build
//! had compiled once more, which also uploaded the whole Actions cache again (issue 385). So
//! the check's entry stays, under a name of its own, and a check looks there first.

use crate::core::action_cache::{ActionCache, ActionCacheEntry, CachedOutput};

fn check_key(result_key: &str) -> String {
    format!("{result_key}:check")
}

fn has_linkable(outputs: &[CachedOutput]) -> bool {
    outputs.iter().any(|o| {
        crate::adapter::rust::artifact_kind::is_linkable(&o.relative_path)
            || super::wasm::is_module(o)
    })
}

/// Publishes a compiled unit's entry. One without anything to link never replaces one with it;
/// the other way round, the replaced entry is kept for checks. False when nothing was written.
pub(crate) fn publish(ac: &ActionCache, entry: &ActionCacheEntry) -> bool {
    let existing = ac.get(&entry.action_key).ok().flatten();
    match (existing, has_linkable(&entry.outputs)) {
        (Some(old), false) if has_linkable(&old.outputs) => return false,
        (Some(mut old), true) if !old.outputs.is_empty() && !has_linkable(&old.outputs) => {
            old.action_key = check_key(&old.action_key);
            let _ = ac.put(&old);
        }
        _ => {}
    }
    ac.put(entry).is_ok()
}

/// The first of `keys` with an entry, and the entry. A check (`metadata_only`) prefers what an
/// earlier check compiled, while `complete` says that its outputs are still in the store.
pub(crate) fn find(
    ac: &ActionCache,
    keys: Vec<String>,
    metadata_only: bool,
    complete: impl Fn(&ActionCacheEntry) -> bool,
) -> Option<(String, ActionCacheEntry)> {
    keys.into_iter().find_map(|key| {
        let checked = metadata_only
            .then(|| ac.get(&check_key(&key)).ok().flatten())
            .flatten()
            .filter(&complete);
        let entry = checked.or_else(|| ac.get(&key).ok().flatten())?;
        Some((key, entry))
    })
}

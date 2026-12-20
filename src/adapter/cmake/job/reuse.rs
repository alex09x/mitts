// Mitts Build — check local CMake results before contacting S3.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{portable::Roots, remote};
use super::*;

fn seed(shared: &Shared<'_>, edge: &Edge, key: Option<&str>, portable: bool) {
    if let (Some(store), Some(key)) = (shared.store, key) {
        if let Ok(Some(entry)) = store.ac.get(key) {
            remote::publish(shared, edge, &entry, portable);
        }
    }
}

pub(super) fn lookup(
    shared: &Shared<'_>,
    edge: &Edge,
    plan: &Cacheable,
    base: &str,
    previous: Option<&EdgeRecord>,
    portable: Option<&Roots>,
    command: String,
) -> Option<Done> {
    let dir = shared.build_dir;
    if super::super::preprocess::clock::intact(shared, edge, previous, base, &command).is_some() {
        if remote::writing() {
            seed(shared, edge, previous.and_then(|r| r.key.as_deref()), false);
        }
        return Some(done(Outcome::UpToDate, None, String::new()));
    }

    let direct = portable.and_then(|_| super::super::direct::lookup(shared, edge));
    let search = || super::super::header_search::Search::new(dir, edge);
    // A depfile alone cannot prove that a higher-priority header is still absent.
    // A portable compile whose probe failed has no proof and will fail again:
    // it keeps the depfile check, as without --portable, instead of rerunning.
    let checked = portable.is_none()
        || direct.is_some()
        || previous.is_some_and(|r| r.command == command && r.preprocessed.is_none());
    // Up to date: same key as last time and the outputs untouched since.
    if let Some(record) = previous.filter(|r| {
        checked
            && r.command == command
            && direct.as_ref().is_none_or(|p| {
                r.preprocessed.as_ref().is_some_and(|proof| {
                    proof.text == p.probe.text && r.discovered.iter().eq(&p.inputs)
                })
            })
    }) {
        let key_now = if direct.is_some() {
            Some(cache::key_from_refs(base, record.discovered.iter()))
        } else if plan.kind == Kind::Compile {
            (cache::still_matches(record.discovered.iter(), dir, shared.hasher)
                && search().is_some_and(|s| s.clear(record.discovered.iter())))
            .then(|| cache::key_from_refs(base, record.discovered.iter()))
        } else {
            Some(base.to_string())
        };
        let outputs_intact = outputs_intact(dir, &record.outputs, &edge.outputs);
        if key_now.is_some() && key_now == record.key && outputs_intact {
            if remote::writing() {
                seed(shared, edge, record.key.as_deref(), false);
                if let Some(hit) = &direct {
                    seed(shared, edge, Some(&hit.key), true);
                }
            }
            return Some(done(Outcome::UpToDate, None, String::new()));
        }
    }
    if let Some(store) = shared.store.filter(|_| portable.is_none()) {
        if let Some((key, entry, discovered)) =
            cache::lookup(store, plan.kind, base, dir, shared.hasher)
        {
            if (plan.kind != Kind::Compile || search().is_some_and(|s| s.clear(&discovered)))
                && cache::restore(store, &entry, dir, shared.hasher).is_ok()
            {
                let record = output_stamps(dir, &edge.outputs).map(|outputs| EdgeRecord {
                    preprocessed: None,
                    compile_us: previous.and_then(|r| r.compile_us),
                    command,
                    key: Some(key),
                    discovered: discovered.into(),
                    outputs,
                    input_time: None,
                });
                remote::publish(shared, edge, &entry, false);
                return Some(done(Outcome::Restored, record, entry.stdout));
            }
        }
    }
    if let Some(verified) = direct {
        if let Some((record, log)) = super::super::portable::restore(
            shared,
            edge,
            &verified.probe,
            base,
            Some((verified.key, verified.inputs)),
        ) {
            return Some(done(Outcome::Direct, Some(record), log));
        }
    }
    None
}

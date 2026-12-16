// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{BuildProgressEvent, HashMap, Mutex, RustBuildOptions};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn report(
    opt: &RustBuildOptions,
    n_total: usize,
    compiled_actions: &AtomicUsize,
    cached_actions: &AtomicUsize,
    resolved_keys: &Mutex<HashMap<String, String>>,
) -> usize {
    let n_compiled = compiled_actions.load(Ordering::Relaxed);
    let n_cached = cached_actions.load(Ordering::Relaxed);
    let n_tainted = resolved_keys
        .lock()
        .unwrap()
        .values()
        .filter(|k| k.contains(":unhashable:"))
        .count();
    crate::core::build_report::set_counts(n_compiled, n_cached, n_total, false);
    if !opt.quiet {
        let stats = format!(
            "[mitts::stats] compiled={} cached={} tainted={} total={} fast_lock=0",
            n_compiled, n_cached, n_tainted, n_total
        );
        // Through the progress callback, so the line lands above the progress bar
        // instead of on top of it.
        match &opt.progress {
            Some(cb) => cb.0(BuildProgressEvent::Diagnostic(stats)),
            None => eprintln!("{stats}"),
        }
    }
    if std::env::var("MITTS_STATS").as_deref() == Ok("json") {
        eprintln!(
            r#"{{"compiled": {}, "cached": {}, "tainted": {}, "total": {}, "fast_lock": 0}}"#,
            n_compiled, n_cached, n_tainted, n_total
        );
    }
    n_tainted
}

/// Snapshots a thread-safe unit map for post-build consumers (e.g. doctests).
pub(super) fn snapshot_map<T: Clone>(
    completed: &Mutex<HashMap<String, T>>,
) -> std::collections::BTreeMap<String, T> {
    completed
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{BuildProgressEvent, CompilationDag, HashMap, Mutex, RustBuildOptions};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn report(
    opt: &RustBuildOptions,
    dag: &CompilationDag,
    n_total: usize,
    compiled_actions: &AtomicUsize,
    cached_actions: &AtomicUsize,
    resolved_keys: &Mutex<HashMap<String, String>>,
) -> usize {
    let n_compiled = compiled_actions.load(Ordering::Relaxed);
    let n_cached = cached_actions.load(Ordering::Relaxed);
    let keys = resolved_keys.lock().unwrap();
    let n_tainted = keys.values().filter(|k| k.contains(":unhashable:")).count();
    let mut causes = BTreeSet::new();
    if n_tainted > 0 && !opt.no_cache && !opt.quiet {
        for (id, key) in keys.iter() {
            let Some(node) = dag.get_node(id) else {
                continue;
            };
            if !is_origin(key, &node.dependencies, &keys) {
                continue;
            }
            let unit = &node.unit;
            let reason = unit
                .manifest_path
                .parent()
                .and_then(super::super::registry_copy_manifest::edited_reason)
                .unwrap_or_else(|| "no reusable result key".into());
            causes.insert(format!(
                "[mitts] {} {}: not cached ({reason})",
                unit.package_name, unit.version
            ));
        }
    }
    drop(keys);
    for message in causes {
        match &opt.progress {
            Some(cb) => cb.0(BuildProgressEvent::Diagnostic(message)),
            None => eprintln!("{message}"),
        }
    }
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

/// Report the package that started the chain, not every package downstream.
fn is_origin(key: &str, deps: &[String], keys: &HashMap<String, String>) -> bool {
    key.contains(":unhashable:")
        && !deps
            .iter()
            .any(|dep| keys.get(dep).is_some_and(|k| k.contains(":unhashable:")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_uncacheable_package_is_reported() {
        let key = "bad:unhashable:1";
        let keys = HashMap::from([("base".into(), "clean".into()), ("leaf".into(), key.into())]);
        assert!(is_origin(key, &["base".into()], &keys));
        assert!(!is_origin(key, &["leaf".into()], &keys));
        assert!(!is_origin("clean", &[], &keys));
    }
}

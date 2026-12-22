/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::dag::CompilationDag;
use super::dag_cache::ExecutionContext;
use super::dag_scheduler::{UnitExecutionStatus, WaveWorkQueue};
use super::dag_unit::execute_unit;
use super::types::BuildProgressEvent;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;

struct WorkGuard<'a> {
    queue: &'a WaveWorkQueue,
    unit_id: String,
    resolved: bool,
}

impl<'a> Drop for WorkGuard<'a> {
    fn drop(&mut self) {
        if !self.resolved {
            self.queue.mark_failed(format!(
                "Worker thread aborted or panicked while executing unit '{}'",
                self.unit_id
            ));
        }
    }
}

/// Shared compilation DAG state accessed by parallel worker threads.
pub(crate) struct WorkerShared<'a> {
    pub dag: &'a CompilationDag,
    pub work_queue: &'a WaveWorkQueue,
    pub in_degrees: &'a HashMap<String, AtomicUsize>,
    pub metadata_signaled: &'a Mutex<HashSet<String>>,
    pub resolved_keys: &'a Mutex<HashMap<String, String>>,
    pub unit_keys: &'a HashMap<String, String>,
    pub deriver: &'a super::key::UnitKeyDeriver,
    /// Units whose compilation failed (after any metadata they may have signalled).
    pub failed_units: &'a Mutex<Vec<String>>,
    /// The target's store for the project's own crates; `None` when they share the cache.
    pub member_store: Option<&'a super::member_store::MemberStore>,
    pub host_store: Option<&'a crate::core::cache_namespace::Stores>,
}

/// Every unit that depends on `unit_id`, directly or through other units.
pub(crate) fn transitive_dependents(dag: &CompilationDag, unit_id: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut stack = vec![unit_id.to_string()];
    while let Some(id) = stack.pop() {
        if let Some(node) = dag.get_node(&id) {
            for dep in &node.dependents {
                if seen.insert(dep.clone()) {
                    stack.push(dep.clone());
                }
            }
        }
    }
    seen.into_iter().collect()
}

/// Worker thread execution loop consuming compilation units from the work queue.
pub(crate) fn run_worker_loop(shared: &WorkerShared<'_>, ctx: &ExecutionContext<'_>) -> Result<()> {
    while let Some((unit_id, lock_mode)) = shared.work_queue.pop_work() {
        let mut guard = WorkGuard {
            queue: shared.work_queue,
            unit_id: unit_id.clone(),
            resolved: false,
        };

        let Some(node) = shared.dag.get_node(&unit_id) else {
            guard.resolved = true;
            shared.work_queue.mark_completed(&unit_id);
            continue;
        };
        let unit = node.unit.clone();
        let mut dep_tainted = false;
        let dep_keys: Vec<(String, String)> = {
            let map = shared.resolved_keys.lock().unwrap();
            for dep_id in &node.dependencies {
                if map.get(dep_id).is_none_or(|rk| rk.contains(":unhashable:")) {
                    dep_tainted = true;
                }
            }
            unit.dependencies
                .iter()
                .filter_map(|dep_id| {
                    shared.dag.get_node(dep_id)?;
                    if let Some(rk) = map.get(dep_id) {
                        if rk.contains(":unhashable:") {
                            dep_tainted = true;
                        }
                        Some((
                            dep_id.clone(),
                            super::dag_unit_publish::strip_unhashable_taint(rk),
                        ))
                    } else {
                        dep_tainted = true;
                        shared.unit_keys.get(dep_id).map(|k| {
                            (
                                dep_id.clone(),
                                super::dag_unit_publish::strip_unhashable_taint(k),
                            )
                        })
                    }
                })
                .collect()
        };
        let dep_refs: Vec<(&str, &str)> = dep_keys
            .iter()
            .map(|(id, k)| (id.as_str(), k.as_str()))
            .collect();
        let local_ctx;
        let ctx = match shared
            .member_store
            .filter(|_| super::unit_inputs::is_mutable_unit(&unit))
        {
            Some(store) => {
                local_ctx = ctx.with_store(&store.cas, &store.ac);
                &local_ctx
            }
            None => match shared
                .host_store
                .filter(|_| super::split_debuginfo::is_host_unit(&unit))
            {
                Some(store) => {
                    local_ctx = ctx.with_store(&store.cas, &store.ac);
                    &local_ctx
                }
                None => ctx,
            },
        };
        let timing = crate::core::unit_timings::unit_started();
        let exec_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _cache_phase = crate::core::cache_phase::enter_unit();
            let base_action_key = shared.deriver.compute_dynamic_key(&unit, &dep_refs)?;
            let untracked_link = super::native_linker::untracked_windows_link_inputs(
                cfg!(windows),
                ctx.opt.native_linker.is_some(),
                &unit,
            );
            let action_key = if dep_tainted || untracked_link {
                super::dag_unit_publish::taint_unhashable_key(&base_action_key)
            } else {
                base_action_key
            };
            execute_unit(&unit, &action_key, ctx, lock_mode)
        }));
        // A contested unit is deferred and runs again later; that run is the one recorded.
        if !matches!(exec_res, Ok(Ok(UnitExecutionStatus::Contested))) {
            let host = if unit.for_host { " [host]" } else { "" };
            crate::core::unit_timings::unit_finished(
                timing,
                format!(
                    "{} {} ({}){host}",
                    unit.package_name, unit.target_name, unit.kind
                ),
                matches!(exec_res, Ok(Ok(_))),
            );
        }

        match exec_res {
            Ok(Ok(UnitExecutionStatus::Success)) => {
                guard.resolved = true;
                let was_meta_signaled = shared.metadata_signaled.lock().unwrap().contains(&unit_id);
                if let Some(node) = shared.dag.get_node(&unit_id) {
                    for dep_id in &node.dependents {
                        if let Some(dep_node) = shared.dag.get_node(dep_id) {
                            let req = super::pipelining::classify_dep_requirement(
                                &dep_node.unit,
                                &node.unit,
                            );
                            if was_meta_signaled
                                && req == super::pipelining::DepRequirement::MetadataOnly
                            {
                                continue;
                            }
                            if let Some(counter) = shared.in_degrees.get(dep_id) {
                                if counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                                    shared.work_queue.push_ready(dep_id.clone());
                                }
                            }
                        }
                    }
                }
                shared.work_queue.mark_completed(&unit_id);
            }
            Ok(Ok(UnitExecutionStatus::Contested)) => {
                guard.resolved = true;
                shared.work_queue.mark_contested(unit_id);
            }
            Ok(Err(err)) => {
                guard.resolved = true;
                super::unit_output::publish_error(ctx, &unit, &err);
                shared.failed_units.lock().unwrap().push(unit_id.clone());
                if let Some(ref cb) = ctx.opt.progress {
                    cb.0(BuildProgressEvent::UnitFailed);
                }
                if shared.work_queue.keeps_going() {
                    shared.work_queue.mark_failed_keep_going(
                        format!("{:#}", err),
                        &transitive_dependents(shared.dag, &unit_id),
                    );
                    continue;
                }
                shared.work_queue.mark_failed(format!("{:#}", err));
                break;
            }
            Err(panic_err) => {
                guard.resolved = true;
                shared.failed_units.lock().unwrap().push(unit_id.clone());
                let msg = if let Some(s) = panic_err.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = panic_err.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "Unknown worker thread panic".to_string()
                };
                let text = format!("Worker thread panicked on unit {unit_id}: {msg}");
                super::unit_output::show_error(ctx.opt, format!("error: {text}\n"));
                shared.work_queue.mark_failed(text);
                break;
            }
        }
    }
    Ok(())
}

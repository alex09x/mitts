/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod report;
mod stores;
use super::dag::CompilationDag;
use super::dag_cache::ExecutionContext;
use super::dag_scheduler::WaveWorkQueue;
use super::native_inputs::{self, build::Natives};
use super::types::{BuildProgressEvent, EffectivePlanExplanation, RustBuildOptions};
use crate::core::action::{Action, ActionResult, BuildPlan};
use crate::core::cache_namespace::Stores;
use anyhow::Result;
use report::snapshot_map;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

/// Executes the compilation DAG natively using direct `rustc` invocations in parallel.
/// Shared artifacts and private workspace outputs use separate stores.
///
/// The store of the project may still be cleaned when it returns: see
/// `member_store::finish_pruning`.
pub fn run_native_dag_build(
    opt: &RustBuildOptions,
    explanation: &EffectivePlanExplanation,
    deriver: &super::key::UnitKeyDeriver,
) -> Result<(BuildPlan, ActionResult)> {
    explanation.manifest_snapshot.verify_fresh()?;
    let _manifest_scope = explanation.manifest_snapshot.enter();
    let unit_keys = &deriver.initial_base_keys;
    let cache_root = crate::core::cache_root::resolve(opt.cache_dir.as_deref());
    crate::core::ephemeral_store::sweep_dead(&cache_root);
    let _gc_lease = crate::core::gc::CacheLease::acquire(Some(&cache_root));
    let (Stores { cas, ac }, host_store) = stores::open(opt, explanation, &cache_root)?;

    // Whole seconds, rounded down, like `ActionCacheEntry::created_at_secs`.
    let build_started_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dag = CompilationDag::from_explanation(explanation)?;
    let rank = cfg!(target_os = "macos") && opt.mode == super::types::BuildMode::Build;
    let work_queue = Arc::new(WaveWorkQueue::for_dag(&dag, rank)?.keep_going(opt.keep_going));

    let completed_artifacts = Arc::new(Mutex::new(HashMap::<String, PathBuf>::new()));
    let completed_cfgs = Arc::new(Mutex::new(HashMap::<String, Vec<String>>::new()));
    let completed_env = Arc::new(Mutex::new(HashMap::<String, HashMap<String, String>>::new()));
    let completed_link_args = Arc::new(Mutex::new(HashMap::<String, Vec<String>>::new()));
    let recorded_actions = Arc::new(Mutex::new(Vec::<Action>::new()));
    let compiler_messages = Arc::new(Mutex::new(Vec::<String>::new()));
    let any_missed = Arc::new(Mutex::new(false));
    let dep_build_metadata =
        Arc::new(Mutex::new(HashMap::<String, HashMap<String, String>>::new()));
    let resolved_keys = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    let root = super::compiler::find_workspace_root(&explanation.manifest_path);
    let patches = super::patch_resolve::path_patch_manifests(&root.join("Cargo.toml"));
    let patches = patches.into_iter().filter_map(|manifest| {
        let digest = crate::core::hash::Sha256::digest_file(&manifest).ok()?;
        Some((manifest, digest))
    });
    let tracked_extra_files: std::collections::BTreeMap<PathBuf, String> = patches.collect();
    let tracked_extra_files = Arc::new(Mutex::new(tracked_extra_files));
    let mut initial_env_vars = std::collections::BTreeMap::new();
    for unit in &explanation.units {
        for var in &unit.env_vars {
            if var == "OUT_DIR"
                || super::env_macro_scope::holds_checkout_path(var)
                || var == "CARGO_CRATE_NAME"
                || var == "CARGO_BIN_NAME"
                || var.starts_with("CARGO_PKG_")
            {
                continue;
            }
            initial_env_vars.insert(var.clone(), std::env::var(var).ok());
        }
        if super::key_flags::unit_has_impure_proc_macro(unit, None)? {
            let names = crate::core::build_env::RUN_VARS.iter();
            initial_env_vars.extend(names.map(|name| (name.to_string(), std::env::var(name).ok())));
        }
    }
    let tracked_env_vars = Arc::new(Mutex::new(initial_env_vars));

    let target_dir = explanation.target_directory.clone();
    fs::create_dir_all(&target_dir)?;
    let _ = fs::write(target_dir.join(".mitts-target"), "mitts-target-v1\n");
    // Held while it builds (for `mitts test`, until its executables have run): another build
    // must not remove what this one uses.
    let target_build = super::target_versions::begin(&target_dir, opt.release);

    let profile_name = &crate::adapter::rust::profile::profile_dir(opt.release);
    let target_index = Arc::new(Mutex::new(crate::core::TargetArtifactIndex::load(
        &target_dir,
        profile_name,
    )));

    let is_cache_enabled = !opt.no_cache;
    // The project's own crates: in the target's store, not the shared one (`member_store`).
    let share = super::member_store::is_shared(opt);
    let member_store = (is_cache_enabled && !share)
        .then(|| super::member_store::MemberStore::open(&target_dir, profile_name))
        .transpose()?;

    if let Some(ref cb) = opt.progress {
        cb.0(BuildProgressEvent::InitTotal {
            total: explanation.units.len(),
            cached: 0,
        });
    }

    let max_concurrency = crate::core::jobs::limit()?;

    let total_units = dag.len();

    let in_degrees: Arc<HashMap<String, std::sync::atomic::AtomicUsize>> = Arc::new(
        dag.node_ids()
            .into_iter()
            .map(|id| {
                let deg = dag.get_node(&id).map(|n| n.dependencies.len()).unwrap_or(0);
                (id, std::sync::atomic::AtomicUsize::new(deg))
            })
            .collect(),
    );

    let mut compile_errors: Vec<String> = Vec::new();
    // A unit's own failure is shown when it happens; an error of the run itself, here.
    let run_failed = |text: String| {
        super::unit_output::show_error(opt, format!("error: {text}\n"));
        text
    };
    let concurrency = max_concurrency.min(total_units.max(1));

    let build_deps =
        super::build_deps::SessionDir::open(opt, cas.root(), &target_dir, profile_name)?;
    let build_deps_dir = build_deps.as_ref().map(|deps| deps.path().to_path_buf());
    let jobserver = Some(Arc::new(
        crate::core::JobserverPool::acquire_or_create_lazy(&cache_root, max_concurrency),
    ));
    let is_first_job = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let script_results = super::dag_unit_build_script::results::ScriptResults::default();
    let natives = Natives::new(native_inputs::build::Settings {
        units: &explanation.units,
        target_dir: &target_dir,
        rustflags: &deriver.target_rustflags,
        explicit_target: super::key_flags::resolve_explicit_target(opt),
        target_triple: deriver.target_triple.clone(),
        host_triple: super::compiler_resolve::resolve_host_triple().to_string(),
        is_check: matches!(
            opt.mode,
            super::types::BuildMode::Check | super::types::BuildMode::Clippy
        ),
    });

    let metadata_signaled = Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));

    let on_metadata_ready = {
        let dag = &dag;
        let in_degrees = Arc::clone(&in_degrees);
        let work_queue = Arc::clone(&work_queue);
        let metadata_signaled = Arc::clone(&metadata_signaled);
        move |completed_unit_id: &str, _rmeta_path: &std::path::Path| {
            let mut sig = metadata_signaled.lock().unwrap();
            if !sig.insert(completed_unit_id.to_string()) {
                return;
            }
            drop(sig);

            if let Some(node) = dag.get_node(completed_unit_id) {
                for dep_id in &node.dependents {
                    if let Some(dep_node) = dag.get_node(dep_id) {
                        if super::pipelining::classify_dep_requirement(&dep_node.unit, &node.unit)
                            == super::pipelining::DepRequirement::MetadataOnly
                        {
                            if let Some(counter) = in_degrees.get(dep_id) {
                                if counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                                    work_queue.push_ready(dep_id.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    let compiled_actions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cached_actions = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let failed_units = Mutex::new(Vec::<String>::new());
    let shared = super::dag_worker::WorkerShared {
        dag: &dag,
        work_queue: &work_queue,
        in_degrees: &in_degrees,
        metadata_signaled: &metadata_signaled,
        resolved_keys: &resolved_keys,
        unit_keys,
        deriver,
        failed_units: &failed_units,
        member_store: member_store.as_ref(),
        host_store: host_store.as_ref(),
    };

    // The lock's presence is only a scheduling hint, never proof of freshness.
    let rebuilding = rank
        && !opt.release
        && opt.profile.is_none()
        && crate::core::FastBuildLock::lock_path_in_target(&target_dir, "dev").is_file();
    let is_filled = build_deps.as_ref().is_some_and(|deps| deps.is_filled());
    let cache_budget =
        crate::core::cache_phase::CachePhaseBudget::for_platform(rebuilding || is_filled);
    thread::scope(|s| {
        let mut handles = Vec::new();

        for _ in 0..concurrency {
            let manifest_snapshot = explanation.manifest_snapshot.clone();
            let cache_budget = cache_budget.clone();
            let shared = &shared;
            let on_metadata_ready = &on_metadata_ready;
            let cas = cas.clone();
            let ac = ac.clone();
            let completed_artifacts = Arc::clone(&completed_artifacts);
            let completed_cfgs = Arc::clone(&completed_cfgs);
            let completed_env = Arc::clone(&completed_env);
            let completed_link_args = Arc::clone(&completed_link_args);
            let recorded_actions = Arc::clone(&recorded_actions);
            let compiler_messages = Arc::clone(&compiler_messages);
            let any_missed = Arc::clone(&any_missed);
            let dep_build_metadata = Arc::clone(&dep_build_metadata);
            let resolved_keys = Arc::clone(&resolved_keys);
            let jobserver = jobserver.clone();
            let is_first_job = Arc::clone(&is_first_job);
            let target_dir = target_dir.clone();
            let toolchain = explanation.toolchain.clone();
            let opt = opt.clone();
            let compiled_actions = Arc::clone(&compiled_actions);
            let cached_actions = Arc::clone(&cached_actions);
            let target_index = Arc::clone(&target_index);
            let tracked_extra_files = Arc::clone(&tracked_extra_files);
            let tracked_env_vars = Arc::clone(&tracked_env_vars);
            let build_deps_dir = build_deps_dir.clone();
            let (script_results, natives) = (&script_results, &natives);

            handles.push(s.spawn(move || -> Result<()> {
                let _manifest_scope = manifest_snapshot.enter();
                let _cache_budget = cache_budget.activate();
                let _build_deps_scope = super::build_deps::enter(build_deps_dir.as_deref());
                let ctx = ExecutionContext {
                    opt: &opt,
                    toolchain: &toolchain,
                    target_dir: &target_dir,
                    cas: &cas,
                    ac: &ac,
                    is_cache_enabled,
                    completed_artifacts: &completed_artifacts,
                    recorded_actions: &recorded_actions,
                    compiler_messages: &compiler_messages,
                    any_missed: &any_missed,
                    dep_build_metadata: &dep_build_metadata,
                    resolved_keys: Some(&resolved_keys),
                    jobserver: jobserver.as_ref(),
                    is_first_job: Some(&is_first_job),
                    on_metadata_ready: Some(on_metadata_ready),
                    compiled_actions: Some(&compiled_actions),
                    cached_actions: Some(&cached_actions),
                    completed_cfgs: Some(&completed_cfgs),
                    completed_env: Some(&completed_env),
                    completed_link_args: Some(&completed_link_args),
                    target_index: Some(&target_index),
                    tracked_extra_files: Some(&tracked_extra_files),
                    tracked_env_vars: Some(&tracked_env_vars),
                    script_results: Some(script_results),
                    natives: Some(natives),
                    unit_flags: Some(&*shared.deriver.flags_by_unit),
                };

                super::dag_worker::run_worker_loop(shared, &ctx)
            }));
        }

        for handle in handles {
            match handle.join() {
                Ok(Err(err)) => compile_errors.push(run_failed(format!("{err:#}"))),
                Err(panic_err) => {
                    let msg = if let Some(s) = panic_err.downcast_ref::<&str>() {
                        s.to_string()
                    } else if let Some(s) = panic_err.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "Unknown worker thread panic".to_string()
                    };
                    compile_errors.push(run_failed(format!("Worker thread panicked: {msg}")));
                }
                Ok(Ok(())) => {}
            }
        }
    });

    super::dag_retract::retract_failed_pipelined_units(&super::dag_retract::RetractScope {
        dag: &dag,
        failed: &failed_units.lock().unwrap(),
        metadata_signaled: &metadata_signaled.lock().unwrap(),
        resolved_keys: &resolved_keys.lock().unwrap(),
        ac: &ac,
        host_ac: host_store.as_ref().map(|s| &s.ac),
        member_ac: member_store.as_ref().map(|s| &s.ac),
        build_started_secs,
    });
    if let Some(store) = member_store {
        store.prune_beside(&format!("{:?}", opt.mode));
    }
    // `mitts test` runs the executables it built next: it keeps the target held until then.
    target_build.end(opt.mode == super::types::BuildMode::Test);

    explanation.manifest_snapshot.verify_fresh()?;
    let _ = target_index.lock().unwrap().save(&target_dir, profile_name);

    if let Some(err) = work_queue.take_error() {
        if !compile_errors.contains(&err) {
            compile_errors.push(err);
        }
    }
    let aborted = !compile_errors.is_empty();
    for err in work_queue.take_unit_errors() {
        if !compile_errors.contains(&err) {
            compile_errors.push(err);
        }
    }
    let skipped = work_queue.skipped_units();
    if !skipped.is_empty() {
        eprintln!(
            "[mitts] --keep-going: skipped {} unit(s) that depend on a failed unit: {}",
            skipped.len(),
            skipped.join(", ")
        );
    }
    if !aborted {
        let (done, total) = work_queue.completed_and_total();
        if done < total {
            compile_errors.push(run_failed(format!(
                "DAG execution stalled: only {done} of {total} compilation units completed"
            )));
        }
    }

    if !compile_errors.is_empty() {
        let combined_error = compile_errors.join("\n");
        let result = ActionResult {
            action_id: "native-dag".to_string(),
            exit_code: 101,
            success: false,
            stdout: String::new(),
            stderr: combined_error,
            cached: false,
        };
        return Ok((
            BuildPlan {
                actions: recorded_actions.lock().unwrap().clone(),
                target_directory: target_dir,
                artifacts: snapshot_map(&completed_artifacts),
                unit_cfgs: snapshot_map(&completed_cfgs),
                unit_env: snapshot_map(&completed_env),
                unit_link_args: snapshot_map(&completed_link_args),
                tracked_extra_files: tracked_extra_files.lock().unwrap().clone(),
                tracked_env_vars: tracked_env_vars.lock().unwrap().clone(),
                inputs_incomplete: true,
            },
            result,
        ));
    }

    let all_cached = !*any_missed.lock().unwrap();
    let actions = recorded_actions.lock().unwrap().clone();
    let stderr = compiler_messages.lock().unwrap().join("\n");

    let n_tainted = report::report(
        opt,
        actions.len(),
        &compiled_actions,
        &cached_actions,
        &resolved_keys,
    );

    let result = ActionResult {
        action_id: "native-dag".to_string(),
        exit_code: 0,
        success: true,
        stdout: String::new(),
        stderr,
        cached: all_cached,
    };

    let extra_files_snap = tracked_extra_files.lock().unwrap().clone();
    let env_vars_snap = tracked_env_vars.lock().unwrap().clone();
    let has_untracked_env = explanation
        .units
        .iter()
        .any(|u| u.cache_eligibility.contains("untracked dynamic env"));

    Ok((
        BuildPlan {
            actions,
            target_directory: target_dir,
            artifacts: snapshot_map(&completed_artifacts),
            unit_cfgs: snapshot_map(&completed_cfgs),
            unit_env: snapshot_map(&completed_env),
            unit_link_args: snapshot_map(&completed_link_args),
            tracked_extra_files: extra_files_snap,
            tracked_env_vars: env_vars_snap,
            inputs_incomplete: n_tainted > 0 || has_untracked_env,
        },
        result,
    ))
}

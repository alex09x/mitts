/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub mod context;
pub(crate) mod lock;

use super::compiler::RustcInvocation;
use super::dag_cache::try_restore_from_cache_with_directives_and_purity;
use super::dag_scheduler::{LockMode, UnitExecutionStatus};
use super::types::{BuildProgressEvent, PlannedCompilationUnit};
use crate::core::action::{Action, ActionKind};
use anyhow::{bail, Result};
pub use context::ExecutionContext;
pub(crate) use lock::{acquire_unit_job_token, UnitJobReservation};
use std::fs;
use std::path::{Path, PathBuf};

/// Compiles or restores a single planned compilation unit with CAS caching and action recording.
pub(crate) fn execute_unit(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    lock_mode: LockMode,
) -> Result<UnitExecutionStatus> {
    let clean_crate = unit.target_name.replace('-', "_");
    let is_executable = matches!(
        unit.kind.as_str(),
        "bin" | "example" | "test" | "custom-test"
    ) && !(unit.is_workspace
        && matches!(
            ctx.opt.mode,
            crate::adapter::BuildMode::Check | crate::adapter::BuildMode::Clippy
        ));

    let has_build_script = super::unit_env::unit_has_build_script(unit);
    let t_bs = std::time::Instant::now();
    // `_holder_release` owns the build script's staging lock (it may be this unit's stable
    // directory) and releases it on every return, including a cache hit.
    let (current_directives, staging_dir_holder, mut retained_job, _holder_release) =
        super::dag_unit_build_script::run_build_script_if_needed(unit, &clean_crate, ctx)?;
    if retained_job.is_none() {
        crate::core::cache_phase::resume();
    }
    if has_build_script {
        crate::core::metrics::record_build_script_duration(t_bs.elapsed());
    }

    let t_key = std::time::Instant::now();
    let pre_key_info = super::dag_unit_build_script::prepare_unit_build_script_keys(
        unit,
        action_key,
        ctx,
        current_directives.as_ref(),
        staging_dir_holder.as_ref(),
    );
    crate::core::metrics::record_unit_key_duration(t_key.elapsed());
    let effective_action_key = pre_key_info.effective_action_key.clone();

    let try_restore = |ctx: &ExecutionContext| -> Result<bool> {
        let t0 = std::time::Instant::now();
        let restored = try_restore_from_cache_with_directives_and_purity(
            unit,
            &effective_action_key,
            ctx,
            is_executable,
            current_directives.as_ref(),
            pre_key_info.build_purity_opt.as_ref(),
        )? || match pre_key_info.ws_fallback_key.as_deref() {
            Some(fb_key) => try_restore_from_cache_with_directives_and_purity(
                unit,
                fb_key,
                ctx,
                is_executable,
                current_directives.as_ref(),
                pre_key_info.build_purity_opt.as_ref(),
            )?,
            None => false,
        };
        if restored {
            crate::core::metrics::record_restore_duration(t0.elapsed());
            if let Some(ref p) = staging_dir_holder {
                let _ = fs::remove_dir_all(p);
            }
            return Ok(true);
        }
        crate::core::metrics::record_restore_miss_duration(t0.elapsed());
        Ok(false)
    };

    // 1. Check Action Cache (read phase)
    let restored = try_restore(ctx)?;
    if std::env::var_os("MITTS_LOG_KEYS").is_some() {
        // With the base key's inputs (`key::log_unit_key`): a unit that misses with an
        // unchanged base key differs here, or was refused at restore.
        eprintln!(
            "[mitts::unit_lookup] {} effective={} fallback={} restored={restored}",
            unit.unit_id(),
            effective_action_key,
            pre_key_info.ws_fallback_key.as_deref().unwrap_or("-"),
        );
    }
    if restored {
        return Ok(UnitExecutionStatus::Success);
    }

    // 2. Single-flight lock, double-checked restore, then CPU reservation on genuine miss
    let lock_action_key = if super::unit_inputs::is_mutable_unit(unit) {
        super::dag_unit_publish::single_flight_action_key(
            ctx.ac.root(),
            &effective_action_key,
            &super::compiler::find_workspace_root(&unit.manifest_path),
        )
    } else {
        effective_action_key.clone()
    };
    let lock_path = ctx.ac.lock_path(&super::single_flight::single_flight_key(
        unit,
        &lock_action_key,
    ));
    let eager_reservation = ctx.jobserver.is_some_and(|js| js.has_implicit_token());
    let (_lock, (_implicit_job_guard, _job_token)) = match lock::admit_unit_compilation(
        &lock_path,
        lock_mode,
        eager_reservation,
        retained_job.take(),
        || try_restore(ctx),
        || acquire_unit_job_token(ctx),
    )? {
        lock::UnitMissAdmission::Restored => return Ok(UnitExecutionStatus::Success),
        lock::UnitMissAdmission::Contested => return Ok(UnitExecutionStatus::Contested),
        lock::UnitMissAdmission::Compile { lock, reservation } => (lock, reservation),
    };

    // Genuinely missed cache and we hold the exclusive compilation lock
    *ctx.any_missed.lock().unwrap() = true;
    if let Some(c) = ctx.compiled_actions {
        c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    static LOG_COMPILE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let should_log = *LOG_COMPILE.get_or_init(|| {
        std::env::var("MITTS_LOG_COMPILE")
            .map(|v| v == "1")
            .unwrap_or(false)
    }) || crate::core::verbosity::level() >= 1;
    if should_log {
        eprintln!(
            "[mitts::compile] package={} target={} kind={}",
            unit.package_name, unit.target_name, unit.kind
        );
    }
    if let Some(ref cb) = ctx.opt.progress {
        cb.0(BuildProgressEvent::Compiling(format!(
            "{} v{}",
            unit.package_name, unit.version
        )));
    }

    // Staging directory for build isolation. Incremental units compile in a per-unit
    // stable directory so rustc can reuse its session (the staging path is part of the
    // tracked command line); the guard releases it when this function returns.
    let (staging_dir, _staging_release) = match staging_dir_holder {
        Some(s) => (s, None),
        None => {
            let dir =
                super::dag_unit_build_script::create_unit_staging_dir(ctx, unit, &clean_crate)?;
            let guard = super::compiler_args::incremental::StableStageRelease(dir.clone());
            (dir, Some(guard))
        }
    };

    // Gather dependencies' CAS artifact paths for --extern, resolving any Cargo package rename aliases
    let explicit_target = super::key_flags::resolve_explicit_target(ctx.opt);
    let extern_crates = super::dag_unit_externs::resolve_for_platform(
        unit,
        &super::dag_unit_externs::snapshot(unit, ctx.completed_artifacts),
        unit.for_host,
        explicit_target.as_deref(),
        false,
    );

    let directives = current_directives.unwrap_or_default();
    let meta_dir = ctx.cas.root().join("metadata");
    if let Ok(toml_str) = toml::to_string(&directives) {
        let safe_meta_key = crate::core::action_cache::safe_key_file_name(&effective_action_key);
        let path = crate::core::cache_layout::path(&meta_dir, &safe_meta_key, ".toml");
        let _ = crate::core::cache_layout::prepare(&path).and_then(|_| fs::write(path, toml_str));
    }
    super::dag_unit_build_script::record_completed_directives(
        &unit.unit_id(),
        &directives,
        ctx.completed_cfgs,
        ctx.completed_env,
        ctx.completed_link_args,
    );
    // The dependencies' link-search directories go to rustc only: they are not this
    // unit's own directives, so they stay out of its purity scan and cache metadata.
    let inherited_dirs = super::dag_unit_build_script::inherit_dep_link_searches(
        unit,
        &directives,
        ctx.completed_link_args,
    );
    let mut rustc_directives = directives.clone();
    rustc_directives.link_searches.extend(inherited_dirs);
    if let Some((original, view)) = rustc_directives.out_dir.clone().and_then(|out| {
        super::compiler_args::incremental::stable_out_dir(&staging_dir, &out).map(|v| (out, v))
    }) {
        // The script's own paths into OUT_DIR follow it to the view: alacritty's
        // `rustc-link-arg-bins=<OUT_DIR>/alacritty.lib` still named the staging directory of
        // the unit that ran the script, which that unit recreates while others link
        // (LNK1181 on Windows; starship's resource file LNK1123).
        super::build_script_directives::rebase_out_dir(&mut rustc_directives, &original, &view);
        rustc_directives.out_dir = Some(view);
    }

    let profile_name = &crate::adapter::rust::profile::profile_dir(ctx.opt.release);
    let cas_artifacts = ctx.cas.root().join("artifacts");
    let active_build_deps = super::build_deps::active_dir();
    let target_deps_dir = ctx.target_dir.join(profile_name).join("deps");
    let deps_dir = if ctx.opt.native {
        active_build_deps.as_deref().unwrap_or(&cas_artifacts)
    } else {
        let _ = fs::create_dir_all(&target_deps_dir);
        &target_deps_dir
    };
    let dest_binary =
        is_executable.then(|| super::dag_unit_publish::unit_dest_binary(unit, ctx, profile_name));
    let extra_compiler_args = ctx.opt.effective_compiler_args();

    let invocation = RustcInvocation {
        unit,
        action_key: &effective_action_key,
        out_dir: &staging_dir,
        dest_binary: dest_binary.as_deref(),
        extern_crates: &extern_crates,
        release: ctx.opt.release,
        features: &unit.features,
        directives: Some(&rustc_directives),
        mode: ctx.opt.mode,
        extra_compiler_args: &extra_compiler_args,
        jobserver_auth: ctx.jobserver.and_then(|j| j.auth()),
        deps_dir: Some(deps_dir),
        target_dir: Some(ctx.target_dir),
        cache_root: ctx.cas.root().parent(),
    };

    let post_rustc_resolved: std::sync::OnceLock<(
        String,
        Option<super::build_script_purity::BuildScriptPurity>,
    )> = std::sync::OnceLock::new();
    let resolve_post_rustc = || {
        post_rustc_resolved.get_or_init(|| {
            crate::adapter::rust::dag_unit_build_script::keys::finalize_post_rustc_purity(
                unit,
                &clean_crate,
                ctx,
                Some(&directives),
                &staging_dir,
                &pre_key_info,
            )
        })
    };

    let early_metadata_files = std::sync::Mutex::new(Vec::<PathBuf>::new());
    let t_rustc = std::time::Instant::now();
    let native_linker = ctx.opt.native_linker.as_deref();
    let output = if let Some(cb) = ctx.on_metadata_ready {
        invocation.execute_pipelined_with_linker(native_linker, |rmeta_path| {
            let (final_key, final_purity) = resolve_post_rustc();
            let ws_root = if super::unit_inputs::is_mutable_unit(unit) {
                Some(super::compiler::find_workspace_root(&unit.manifest_path))
            } else {
                None
            };
            let clean_final = super::dag_unit_publish::strip_unhashable_taint(final_key);
            let resolved_det = super::dag_unit_publish::resolve_unit_result_key(
                unit,
                &clean_final,
                &staging_dir,
                ws_root.as_deref(),
                final_purity.as_ref(),
                directives.out_dir.as_deref(),
            );
            let early_rk = if !ctx.is_cache_enabled || final_key.contains(":unhashable:") {
                super::dag_unit_publish::taint_unhashable_key(
                    resolved_det.as_deref().unwrap_or(&clean_final),
                )
            } else {
                resolved_det
                    .unwrap_or_else(|| super::dag_unit_publish::taint_unhashable_key(&clean_final))
            };
            let artifact_key =
                super::dag_unit_publish::artifact_disambiguator(&early_rk, Some(&staging_dir));
            let meta_stored = super::build_deps::is_importable_crate_unit(unit)
                .then(|| ctx.cas.store_file(rmeta_path).ok())
                .flatten();
            if let Some(rk_map) = ctx.resolved_keys {
                // Pipelined dependents key on the same rmeta binding the final publish
                // records, so both sides of one build agree on this unit's key.
                let bound = match (&meta_stored, rmeta_path.file_name()) {
                    (Some((meta_hash, _)), Some(fname)) => {
                        super::dag_unit_publish::bind_interface_digest(
                            &early_rk,
                            [(Path::new(fname), meta_hash.as_str())],
                        )
                    }
                    // An importable crate whose rmeta could not be stored has no
                    // binding to offer; its dependents must not reach the cache.
                    _ if super::build_deps::is_importable_crate_unit(unit) => {
                        super::dag_unit_publish::taint_unhashable_key(&early_rk)
                    }
                    _ => early_rk.clone(),
                };
                rk_map.lock().unwrap().insert(unit.unit_id(), bound);
            }

            if super::build_deps::is_importable_crate_unit(unit) {
                if let Some((meta_hash, _)) = meta_stored {
                    let bdeps_meta = active_build_deps
                        .as_deref()
                        .zip(rmeta_path.file_name())
                        .and_then(|(bdeps, fname)| {
                            super::build_deps::materialize_in_dir(
                                ctx.cas,
                                bdeps,
                                Path::new(fname),
                                &meta_hash,
                            )
                            .ok()
                        });
                    if let Ok(named) = ctx.cas.named_artifact_path_with_disambiguator(
                        &unit.target_name,
                        &meta_hash,
                        &artifact_key,
                        "rmeta",
                    ) {
                        // The shared alias is named after the result key and may serve a
                        // concurrent build of the same key: it stays; the per-build copy goes.
                        early_metadata_files
                            .lock()
                            .unwrap()
                            .extend(bdeps_meta.clone());
                        let published = bdeps_meta.unwrap_or(named);
                        ctx.completed_artifacts
                            .lock()
                            .unwrap()
                            .insert(unit.unit_id(), published.clone());
                        cb(&unit.unit_id(), &published);
                    }
                    if !ctx.opt.native || unit.is_workspace {
                        if let Some(fname) = rmeta_path.file_name() {
                            let _ = fs::create_dir_all(&target_deps_dir);
                            let dep_copy = target_deps_dir.join(fname);
                            let _ = crate::core::reflink_or_copy(rmeta_path, &dep_copy, false);
                            early_metadata_files.lock().unwrap().push(dep_copy);
                        }
                    }
                }
            }
        })
    } else {
        invocation.execute_pipelined_with_linker(native_linker, |_| {})
    };
    // A unit that fails after signalling its metadata takes that metadata back (issue 89):
    // its target/ copy and per-build dependency file, its completed artifact and its
    // resolved key, so no later reader finds a failed unit's crate and a dependent popped
    // before the abort is keyed as tainted. The shared alias is named after the result key
    // and may serve a concurrent compile of that key, so it stays. Dependents' cache entries
    // are retracted by the runner once every worker has stopped (`dag_retract`).
    let output = match output {
        Ok(out) if out.success => out,
        other => {
            for path in early_metadata_files.lock().unwrap().drain(..) {
                let _ = fs::remove_file(path);
            }
            ctx.completed_artifacts
                .lock()
                .unwrap()
                .remove(&unit.unit_id());
            if let Some(rk_map) = ctx.resolved_keys {
                rk_map.lock().unwrap().remove(&unit.unit_id());
            }
            other?
        }
    };
    crate::core::metrics::record_rustc_duration(t_rustc.elapsed());
    if let Some(link) = output.link_time {
        crate::core::unit_timings::note_link(link);
    }
    drop(_job_token);
    drop(_implicit_job_guard);
    // Publish completed compiler output without waiting behind cache readers.

    if !output.stdout.is_empty() {
        ctx.compiler_messages
            .lock()
            .unwrap()
            .push(output.stdout.clone());
        if let Some(ref cb) = ctx.opt.progress {
            cb.0(BuildProgressEvent::CompilerMessage(output.stdout.clone()));
        }
    }
    // Shown once per build like Cargo; the cache entry keeps the full text.
    super::unit_output::publish(
        ctx,
        unit,
        &output.stderr,
        (!output.success).then_some(output.command_line.as_str()),
    );

    if !output.success {
        let _ = fs::remove_dir_all(&staging_dir);
        // Where rustc ran, which its `--> path:line:col` locations are relative to (the
        // workspace root for a member): the package directory left the human report of a
        // member's error without its location and snippet (#195).
        let pkg_dir = output.working_dir.clone().unwrap_or_else(|| {
            unit.manifest_path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf()
        });
        bail!(
            "rustc failed for unit '{}' (exit code {}):\n  command: {}\n  cwd: {}\n{}",
            unit.unit_id(),
            output.exit_code,
            output.command_line,
            pkg_dir.display(),
            output.stderr
        );
    }

    let (final_key, final_purity) = resolve_post_rustc();
    let t_pub = std::time::Instant::now();
    let action_outputs =
        super::dag_unit_publish::publish_unit_artifacts(super::dag_unit_publish::PublishArgs {
            unit,
            action_key: final_key,
            ctx,
            staging_dir: &staging_dir,
            dest_binary: dest_binary.as_deref(),
            output: &output,
            out_dir_purity: final_purity.as_ref(),
            out_dir: directives.out_dir.as_deref(),
        })?;
    crate::core::metrics::record_publish_duration(t_pub.elapsed());

    // Clean up staging directory immediately to guarantee zero workspace target pollution
    let _ = fs::remove_dir_all(&staging_dir);

    ctx.recorded_actions.lock().unwrap().push(Action {
        id: unit.unit_id(),
        kind: if is_executable {
            ActionKind::CompileBin
        } else {
            ActionKind::CompileRlib
        },
        description: format!("Compiled {}", unit.unit_id()),
        toolchain: ctx.toolchain.clone(),
        inputs: Vec::new(),
        outputs: action_outputs,
        args: Vec::new(),
        env: super::unit_env::compute_unit_rustc_env_with_target(
            unit,
            Some(&directives),
            None,
            Some(ctx.target_dir),
            ctx.opt.release,
        ),
        dependencies: unit.dependencies.clone(),
    });

    if let Some(ref cb) = ctx.opt.progress {
        cb.0(BuildProgressEvent::UnitFinished);
    }

    Ok(UnitExecutionStatus::Success)
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub mod compile;
pub mod keys;
pub(crate) mod reads;
pub mod results;
pub mod script_inputs;

pub(crate) use keys::prepare_unit_build_script_keys;

use super::build_script::execute_build_script_with_key;
use super::build_script_directives::BuildScriptDirectives;
use super::dag_cache::ExecutionContext;
use super::types::PlannedCompilationUnit;
use super::unit_output::UnitFailure;
use crate::adapter::rust::dag_unit_build_script::keys::{
    register_directives_in_ctx, register_watched_in_ctx,
};
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Staging directory for compiling `unit` or its build script: the stable per-unit one when the unit compiles
/// incrementally and it is free, otherwise a fresh private one. A stable directory stays
/// locked until `release_stable_staging` (see `StableStageRelease`).
pub(crate) fn create_unit_staging_dir(
    ctx: &ExecutionContext,
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    is_script: bool,
) -> Result<PathBuf> {
    use super::compiler_args::incremental;
    if let super::debug_map::DebugMap::Kept(dir) = super::debug_map::of(ctx, unit) {
        let (release, mode) = (ctx.opt.release, ctx.opt.mode);
        let target_dir = ctx.target_dir;
        let lasting =
            incremental::lasting_staging_dir(&dir, target_dir, unit, is_script, release, mode);
        // `None` when several other processes compile the unit: this one's objects do not stay.
        if let Some(dir) = lasting {
            return Ok(dir);
        }
    }
    let stable = incremental::unit_applies(unit, ctx.opt.release, ctx.opt.mode)
        .then(|| {
            incremental::stable_staging_dir(
                ctx.cas.root(),
                ctx.target_dir,
                unit,
                clean_crate,
                ctx.opt.release,
                ctx.opt.mode,
            )
        })
        .flatten();
    match stable {
        Some(dir) => Ok(dir),
        None => create_staging_dir(ctx.cas.root(), clean_crate),
    }
}

pub(crate) fn create_staging_dir(cas_root: &Path, clean_crate: &str) -> Result<PathBuf> {
    static STAGE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let tmp_root = crate::core::cache_namespace::compiler_tmp(cas_root);
    fs::create_dir_all(&tmp_root)?;
    let mut rng = super::dag_scheduler::FastPrng::from_env();
    for _ in 0..64 {
        let seq = STAGE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nonce = rng.next_u64() ^ seq;
        let s = tmp_root.join(format!(
            "stage_{clean_crate}_{}_{:016x}",
            std::process::id(),
            nonce
        ));
        match fs::create_dir(&s) {
            Ok(()) => return Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!(
        "Failed to create unique staging directory in {:?}",
        tmp_root
    )
}

/// What running (or restoring) a unit's build script hands the compile: its directives,
/// the staging directory it ran in, the job token it holds, and the guard of that
/// directory's stable-staging lock.
pub(crate) type BuildScriptOutcome<'a> = (
    Option<BuildScriptDirectives>,
    Option<PathBuf>,
    Option<super::dag_unit::UnitJobReservation<'a>>,
    Option<super::compiler_args::incremental::StableStageRelease>,
);

pub(crate) fn run_build_script_if_needed<'a>(
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    ctx: &ExecutionContext<'a>,
) -> Result<BuildScriptOutcome<'a>> {
    if !super::unit_env::unit_has_build_script(unit) {
        return Ok((None, None, None, None));
    }
    // `target.<triple>.<links>` replaces the script: nothing to compile or run.
    let config_dir = unit
        .workspace_root
        .as_deref()
        .map(super::cargo_config::resolve_config_start_dir)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if let Some(directives) = super::build_script_override::directives_for(
        unit,
        ctx.opt.target_triple.as_deref(),
        &config_dir,
    )? {
        register_directives_in_ctx(unit, &directives, ctx);
        register_watched_in_ctx(unit, &directives, ctx);
        return Ok((Some(directives), None, None, None));
    }

    let extern_crates = super::dag_unit_externs::build_script_externs(
        unit,
        &super::dag_unit_externs::snapshot(unit, ctx.completed_artifacts),
        super::key_flags::resolve_explicit_target(ctx.opt).as_deref(),
    );
    let artifacts_dir = ctx.cas.root().join("artifacts");
    let mut build_dep_env = HashMap::new();
    {
        let all_meta = ctx.dep_build_metadata.lock().unwrap();
        for dep_id in &unit.dependencies {
            let clean_dep_id = dep_id.strip_suffix(":host").unwrap_or(dep_id);
            let dep_pkg = clean_dep_id.split("::").next().unwrap_or(clean_dep_id);
            let pkg_name_only = dep_pkg.split('@').next().unwrap_or(dep_pkg);
            for key in [dep_id.as_str(), clean_dep_id, pkg_name_only] {
                if let Some(vars) = all_meta.get(key) {
                    build_dep_env.extend(vars.clone());
                }
            }
        }
    }

    // What the result depends on that is not the same for the whole build.
    let request = {
        let mut env: Vec<_> = build_dep_env.iter().collect();
        env.sort();
        let (package, manifest) = (&unit.package_id, &unit.manifest_path);
        let (for_host, features) = (unit.for_host, &unit.features);
        format!("{package}\n{manifest:?}\n{for_host}\n{features:?}\n{extern_crates:?}\n{env:?}")
    };
    // Held until the result is settled: the package's other units wait for it here.
    let slot = ctx.script_results.map(|results| results.slot(&request));
    let mut settled = slot.as_ref().map(|slot| slot.hold());
    let is_first = settled.as_ref().is_none_or(|settled| settled.is_none());
    let restore = || {
        super::build_script::try_restore_build_script_with_key(
            unit,
            ctx.opt.release,
            &unit.features,
            ctx.opt.target_triple.as_deref(),
            Some(&artifacts_dir),
            &extern_crates,
            Some(&build_dep_env),
        )
    };

    // 1. Check CAS execution cache BEFORE allocating any staging directory or jobserver token
    let is_there = |d: &BuildScriptDirectives| d.out_dir.as_ref().is_none_or(|out| out.is_dir());
    let (cached_directives, build_key_opt) = match settled.as_deref() {
        Some(Some((d, key))) if is_there(d) => (Some(d.clone()), key.clone()),
        _ if ctx.opt.no_cache => (None, None),
        _ => restore()?,
    };
    // A cached script that writes into a writable OUT_DIR (`scratch`) is restored only where
    // its writes are present; elsewhere (another project, after `clean`) it runs again.
    let script_cache_dir = build_key_opt.as_deref().map(|key| {
        (
            super::build_script_cas::ScriptPaths::new(ctx.cas.root(), key).dir,
            key.to_string(),
        )
    });
    let side_effects_missing = |d: Option<BuildScriptDirectives>| {
        d.filter(|_| {
            !script_cache_dir
                .as_ref()
                .is_some_and(|(dir, key)| super::writable_out_dir::writes_missing(dir, key))
        })
    };
    let cached_directives = side_effects_missing(cached_directives);
    // Owns the stable staging lock from creation on: every early return below releases it.
    let mut stage_guard = None;
    let (directives, staging_dir_opt, retained_job) = if let Some(d) = cached_directives {
        (d, None, None)
    } else {
        // 2. Cache miss. The units of one package (the library and its unit tests, say)
        // miss together on a cold build; a single-flight lock on the script's key lets
        // the first one run it and the others restore its result instead of running the
        // same script again in parallel.
        let _script_lock = match build_key_opt.as_deref() {
            Some(key) => Some(crate::core::lock::FileLock::acquire_exclusive(
                &ctx.ac.lock_path(&format!("build_script:{key}")),
            )?),
            None => None,
        };
        let rechecked = match build_key_opt {
            Some(_) => restore()?.0,
            None => None,
        };
        // A result published while we waited (another worktree of the swarm ran the
        // script) is used like a first-try hit: the clippy pass over build.rs below still
        // runs, so the lint shows up whichever process ran the script.
        if let Some(d) = side_effects_missing(rechecked) {
            (d, None, None)
        } else {
            let job_reservation = super::dag_unit::acquire_unit_job_token(ctx)?;
            let staging_dir = create_unit_staging_dir(ctx, unit, clean_crate, true)?;
            stage_guard = Some(super::compiler_args::incremental::StableStageRelease(
                staging_dir.clone(),
            ));
            let before = super::writable_out_dir::snapshot();
            // Marked before the script can publish its cache entry (see `mark_may_write`).
            let marked_now = match script_cache_dir.as_ref() {
                Some((dir, _)) => super::writable_out_dir::mark_may_write(dir)?,
                None => false,
            };
            let mut build_dep_link_searches = inherit_dep_link_searches(
                unit,
                &BuildScriptDirectives::default(),
                ctx.completed_link_args,
            );
            // The directory the unit's own compile searches for transitive dependencies
            // (`execute_unit`): outside `--native` the target's `deps/`. With the store's
            // artifacts directory alone, rustc found the `--extern` rlib but could not load
            // it on Windows (E0463 for serde_with in bat's build script, shadow_rs in
            // starship's, clap in bottom's); adding this directory made the same command pass.
            if !ctx.opt.native {
                let profile = super::profile::profile_dir(ctx.opt.release);
                let deps = ctx.target_dir.join(&profile).join("deps");
                build_dep_link_searches.push(format!("dependency={}", deps.display()));
            }
            let d = match execute_build_script_with_key(
                unit,
                &staging_dir,
                ctx.opt.release,
                &unit.features,
                ctx.opt.target_triple.as_deref(),
                Some(&artifacts_dir),
                &extern_crates,
                Some(&build_dep_env),
                build_key_opt.as_deref(),
                !ctx.opt.no_cache,
                ctx.jobserver.and_then(|j| j.auth()),
                &build_dep_link_searches,
                ctx.opt.effective_diagnostic_format(),
            ) {
                Ok(d) => d,
                Err(err) => {
                    super::debug_map::objects::remove_staging(&staging_dir);
                    // The may-write mark of this failed attempt goes; a failure to remove it
                    // is reported after the build failure, never instead of it.
                    let cleanup = script_cache_dir.as_ref().map_or(Ok(()), |(dir, _)| {
                        super::writable_out_dir::unmark_after_failure(dir, marked_now)
                    });
                    let text = match cleanup {
                        Ok(()) => format!("{err:#}"),
                        Err(error) => format!("{err:#}\n(also: {error:#})"),
                    };
                    if let Some(failed) = err.downcast_ref::<compile::ScriptNotCompiled>() {
                        super::unit_output::publish_failed(ctx, &script_unit(unit), &failed.output);
                        return Err(UnitFailure::shown(text).into());
                    } else if err.is::<UnitFailure>() {
                        return Err(UnitFailure::new(text).into());
                    }
                    bail!(text);
                }
            };
            if let Some((dir, key)) = script_cache_dir.as_ref() {
                super::writable_out_dir::record_writes(
                    &before,
                    &super::writable_out_dir::snapshot(),
                    dir,
                    key,
                    marked_now,
                )?;
            }
            (d, Some(staging_dir), Some(job_reservation))
        }
    };
    // Also when the script watches a file that is not there: it has run in this build. What an
    // uncached build made, or one that could not store it, is in the staging directory of this
    // unit alone, which goes with the unit.
    let is_shared = script_cache_dir.as_ref().is_some_and(|(stored, _)| {
        let out_dir = directives.out_dir.as_ref();
        out_dir.is_none_or(|out| out.starts_with(stored) && out.is_dir())
    });
    if let Some(settled) = settled.as_mut().filter(|_| is_shared) {
        **settled = Some((directives.clone(), build_key_opt.clone()));
    }
    drop(settled);

    if ctx.opt.mode == super::types::BuildMode::Clippy && unit.is_primary {
        let already_linted = ctx.resolved_keys.is_some_and(|rk| {
            rk.lock()
                .unwrap()
                .insert(format!("__clippy_bs__:{}", unit.package_id), String::new())
                .is_some()
        });
        if !already_linted {
            let bs_unit = script_unit(unit);
            if bs_unit.src_path.is_file() {
                let _clippy_job = if retained_job.is_none() {
                    Some(super::dag_unit::acquire_unit_job_token(ctx)?)
                } else {
                    None
                };
                let temp_stage = match staging_dir_opt {
                    Some(ref s) => (s.clone(), false),
                    None => (create_staging_dir(ctx.cas.root(), clean_crate)?, true),
                };
                let bs_out = temp_stage.0.join("clippy_build_script");
                let extra_compiler_args = ctx.opt.effective_compiler_args();
                let active_bdeps = super::build_deps::active_dir();
                let inv = super::compiler::RustcInvocation {
                    unit: &bs_unit,
                    action_key: "build_script_clippy",
                    out_dir: &bs_out,
                    dest_binary: None,
                    extern_crates: &extern_crates,
                    release: ctx.opt.release,
                    features: &unit.features,
                    directives: None,
                    mode: super::types::BuildMode::Clippy,
                    extra_compiler_args: &extra_compiler_args,
                    jobserver_auth: ctx.jobserver.and_then(|j| j.auth()),
                    deps_dir: active_bdeps.as_deref().or(Some(&artifacts_dir)),
                    target_dir: Some(ctx.target_dir),
                    cache_root: Some(ctx.cas.cache_root()),
                };
                let out_res = inv.execute();
                drop(_clippy_job);
                if temp_stage.1 {
                    let _ = fs::remove_dir_all(&temp_stage.0);
                }
                let out = out_res?;
                if !out.success {
                    if let Some(ref s) = staging_dir_opt {
                        super::debug_map::objects::remove_staging(s);
                    }
                    super::unit_output::publish_failed(ctx, &bs_unit, &out);
                    return Err(UnitFailure::shown(format!(
                        "clippy failed for build.rs of unit '{}' (exit code {}):\n{}",
                        unit.unit_id(),
                        out.exit_code,
                        out.stderr
                    ))
                    .into());
                }
                super::unit_output::publish(ctx, &bs_unit, &out.stderr);
            }
        }
    }

    // `scratch`: OUT_DIR in the target directory, writable, as Cargo has it.
    let mut directives = directives;
    if super::writable_out_dir::needs_writable_out_dir(unit) {
        let dest = super::writable_out_dir::out_dir_in_target(
            unit,
            ctx.target_dir,
            &super::profile::custom::profile_dir(ctx.opt.release),
            clean_crate,
        );
        super::writable_out_dir::relocate(&mut directives, &dest)?;
    }

    show_warnings(ctx, unit, &directives.warnings);
    register_directives_in_ctx(unit, &directives, ctx);
    if is_first {
        register_watched_in_ctx(unit, &directives, ctx);
    }

    Ok((Some(directives), staging_dir_opt, retained_job, stage_guard))
}

/// The unit of `unit`'s build script, which Clippy lints and a compile error names.
fn script_unit(unit: &PlannedCompilationUnit) -> PlannedCompilationUnit {
    PlannedCompilationUnit {
        kind: "custom-build".to_string(),
        target_name: "build_script_build".to_string(),
        src_path: super::build_script::resolve_build_script_path(unit).unwrap_or_default(),
        for_host: true,
        ..unit.clone()
    }
}

/// A build script's `cargo:warning=` lines, as Cargo shows them: `warning: <pkg>@<version>:
/// <text>`, after a run and after a cache hit alike, and only for local packages (Cargo
/// hides the warnings of registry and git packages unless `-vv`, which prints the
/// script's whole output).
fn show_warnings(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, warnings: &[String]) {
    if warnings.is_empty() || super::unit_output::from_registry_or_git(unit) {
        return;
    }
    for text in warnings {
        let line = format!("warning: {}@{}: {}", unit.package_name, unit.version, text);
        // Every unit of the package reaches here with the same script result: once per build.
        {
            let mut shown = ctx.compiler_messages.lock().unwrap();
            if shown.contains(&line) {
                continue;
            }
            shown.push(line.clone());
        }
        match ctx.opt.progress {
            Some(ref cb) => cb.0(super::types::BuildProgressEvent::CompilerMessage(line)),
            None => eprintln!("{line}"),
        }
    }
}

/// Records build script directives into thread-safe maps for downstream compilation and doctests.
pub fn record_completed_directives(
    unit_id: &str,
    directives: &BuildScriptDirectives,
    cfgs_map: Option<&super::dag_cache::CompletedCfgsMap>,
    env_map: Option<&super::dag_cache::CompletedEnvMap>,
    link_map: Option<&super::dag_cache::CompletedLinkArgsMap>,
) {
    if let Some(cfgs) = cfgs_map {
        if !directives.cfgs.is_empty() {
            cfgs.lock()
                .unwrap()
                .insert(unit_id.to_string(), directives.cfgs.clone());
        }
    }
    if let Some(envs) = env_map {
        let mut u_env = directives.envs.clone();
        if let Some(ref out) = directives.out_dir {
            u_env.insert("OUT_DIR".to_string(), out.to_string_lossy().to_string());
        }
        if !u_env.is_empty() {
            envs.lock().unwrap().insert(unit_id.to_string(), u_env);
        }
    }
    if let Some(links) = link_map {
        let mut args = Vec::new();
        for s in &directives.link_searches {
            args.extend(["-L".to_string(), s.clone()]);
        }
        for l in &directives.link_libs {
            args.extend(["-l".to_string(), l.clone()]);
        }
        for a in &directives.link_args {
            args.extend(["-C".to_string(), format!("link-arg={a}")]);
        }
        if !args.is_empty() {
            links.lock().unwrap().insert(unit_id.to_string(), args);
        }
    }
}

/// The `-L` search directories a unit inherits from the build scripts of its dependency
/// closure. Cargo passes every dependency's `cargo:rustc-link-search` to the units that
/// depend on it, because a native library linked as `dylib` is resolved only when the
/// final binary is linked. The directories are also recorded under this unit's id, so the
/// closure reaches each dependent through its direct dependencies.
pub fn inherit_dep_link_searches(
    unit: &PlannedCompilationUnit,
    own: &BuildScriptDirectives,
    link_map: Option<&super::dag_cache::CompletedLinkArgsMap>,
) -> Vec<String> {
    let Some(links) = link_map else {
        return Vec::new();
    };
    let own_dirs: std::collections::HashSet<&str> =
        own.link_searches.iter().map(String::as_str).collect();
    let mut inherited: Vec<String> = Vec::new();
    {
        let map = links.lock().unwrap();
        for dep_id in &unit.dependencies {
            let host_id = format!("{dep_id}:host");
            let args = map
                .get(dep_id)
                .or_else(|| map.get(&host_id))
                .or_else(|| dep_id.strip_suffix(":host").and_then(|d| map.get(d)));
            let Some(args) = args else {
                continue;
            };
            let mut it = args.iter();
            while let Some(arg) = it.next() {
                if arg == "-L" {
                    if let Some(dir) = it.next() {
                        if !own_dirs.contains(dir.as_str()) && !inherited.contains(dir) {
                            inherited.push(dir.clone());
                        }
                    }
                }
            }
        }
    }
    if !inherited.is_empty() {
        let mut map = links.lock().unwrap();
        let entry = map.entry(unit.unit_id()).or_default();
        for dir in &inherited {
            if !entry.windows(2).any(|w| w[0] == "-L" && &w[1] == dir) {
                entry.extend(["-L".to_string(), dir.clone()]);
            }
        }
    }
    inherited
}

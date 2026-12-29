/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::planner::explain_plan;
use super::types::{BuildProgressEvent, RustAdapterError, RustBuildOptions};
use crate::adapter::RustAdapter;
use crate::core::action::{Action, ActionKind, ActionResult, BuildPlan};
use crate::core::build_lock::{FastBuildLock, FreshnessCheckArgs, FreshnessResult};
use crate::core::build_logger::BuildLogger;
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;

#[path = "builder_options.rs"]
mod options;
#[path = "builder_state.rs"]
mod state;
pub use options::compute_options_hash;
use state::{fast_lock_enabled, phase_times, record_state_and_trace};

/// When it is dropped, the stores of the target directory are clean.
struct Cleaned(std::path::PathBuf);

impl Drop for Cleaned {
    fn drop(&mut self) {
        super::member_store::finish_pruning(&self.0);
    }
}

/// Executes the build purely natively with parallel rustc DAG compilation and CAS caching.
pub fn build(opt: &RustBuildOptions) -> Result<(BuildPlan, ActionResult)> {
    crate::core::jobs::limit()?;
    let mut selected = opt.with_package_specs_split();
    super::profile::custom::select(&mut selected)?;
    let opt = &selected;
    super::diagnostic_dedupe::reset();
    super::toolchain_probes::set_cache_root(&crate::core::cache_root::resolve(
        opt.cache_dir.as_deref(),
    ));
    let _manifest_scope = super::manifest_snapshot::ManifestSnapshot::default().enter();
    let manifest_path = RustAdapter::resolve_manifest(opt)?;
    let project_dir = manifest_path.parent().unwrap_or(Path::new("."));
    let config_dir = super::cargo_config::resolve_config_start_dir_with_opt(
        project_dir,
        opt.start_dir.as_deref(),
    );
    let wrappers = crate::adapter::rust::compiler_wrappers::compiler_wrappers(&config_dir, true)?;
    let mut uncached_opt = opt.clone();
    uncached_opt.build_warnings = super::build_warnings::load(&config_dir)?;
    if matches!(
        uncached_opt.build_warnings,
        super::build_warnings::Policy::Deny(_)
    ) {
        // A fast lock has no diagnostics. Restore the units and check their messages.
        uncached_opt.fast_lock = Some(false);
    }
    if cfg!(windows) && opt.native_linker.is_some() {
        // Linker-read PDBs and manifests are not yet represented in the fast-lock inputs.
        uncached_opt.fast_lock = Some(false);
        if !opt.no_cache && !opt.quiet {
            eprintln!("Mitts Link: Windows linked outputs are uncached while external PDB and manifest inputs are untracked");
        }
    }
    if !wrappers.is_empty() {
        if crate::adapter::rust::compiler_wrappers::wrapper_cache_enabled() {
            // Fail closed if any configured wrapper cannot be resolved or hashed on disk.
            crate::adapter::rust::compiler_wrappers::resolve_wrapper_identities(&config_dir, true)?;
        } else {
            uncached_opt.no_cache = true;
            uncached_opt.fast_lock = Some(false);
            if !opt.no_cache && !opt.quiet {
                eprintln!(
                    "{}",
                    crate::adapter::rust::compiler_wrappers::uncached_wrapper_warning(&wrappers)
                );
            }
        }
    }
    let opt = &uncached_opt;
    let target_dir = RustAdapter::resolve_target_dir(&manifest_path, opt)?;
    let _ = std::fs::create_dir_all(&target_dir);
    let _ = std::fs::write(target_dir.join(".mitts-target"), "mitts-target-v1\n");
    let clean_lock_path = target_dir.join(".mitts-clean.lock");
    let _clean_guard = crate::core::lock::FileLock::acquire_shared(&clean_lock_path).ok();
    let _gc_lease = crate::core::gc::CacheLease::acquire(opt.cache_dir.as_deref());
    let _digests = crate::core::watched::remember_in(&target_dir);
    let copies = crate::core::cargo_registry_copy::Built::in_target(&target_dir);
    let log_path = target_dir.join("build.log");
    let mut logger = BuildLogger::new(Some(log_path));

    let base_profile = match (opt.mode, opt.release) {
        (super::types::BuildMode::Check, true) => "check-release",
        (super::types::BuildMode::Check, false) => "check",
        (super::types::BuildMode::Clippy, true) => "clippy-release",
        (super::types::BuildMode::Clippy, false) => "clippy",
        (super::types::BuildMode::Test, true) => "test-release",
        (super::types::BuildMode::Test, false) => "test",
        (super::types::BuildMode::Build, true) => "release",
        (super::types::BuildMode::Build, false) => "dev",
    };
    // A custom profile keeps a fast lock of its own.
    let profile_label = match &opt.profile {
        Some(custom) => format!("{base_profile}-profile-{custom}"),
        None => base_profile.to_string(),
    };
    let profile = profile_label.as_str();
    crate::core::unit_timings::set_build(&target_dir, profile);

    // Validate unsupported options explicitly
    for arg in &opt.extra_args {
        if arg.starts_with("--unsupported") {
            return Err(RustAdapterError::UnsupportedOption(arg.clone()).into());
        }
    }

    let toolchain = logger.measure("toolchain", "Detected rustc toolchain", || {
        RustAdapter::detect_toolchain()
    })?;
    super::native_linker::validate_build(opt, &toolchain, &config_dir)?;
    crate::core::build_report::begin();
    super::link_timing::reset();
    crate::core::slow_units::reset();
    let _slow_units =
        crate::core::slow_units::watch(super::unit_watch::sink(opt.progress.clone(), opt.quiet));
    crate::core::build_report::set_rustc(&toolchain.version);

    let options_hash = compute_options_hash(opt, &target_dir, &manifest_path);

    if !opt.crate_types.is_empty() {
        if !opt.lib_only && !opt.for_one_target {
            anyhow::bail!("--crate-type requires --lib in native Mitts builds");
        }
        for crate_type in &opt.crate_types {
            if !matches!(
                crate_type.as_str(),
                "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
            ) {
                anyhow::bail!("unsupported --crate-type `{crate_type}`");
            }
        }
    }
    if opt.target_triple.is_some()
        && opt
            .extra_args
            .iter()
            .any(|arg| arg == "--target" || arg.starts_with("--target="))
    {
        anyhow::bail!("pass --target before `--`; do not also forward a rustc --target option");
    }

    // A fast-lock hit must not bypass the lockfile contract selected by this invocation.
    if opt.locked || opt.frozen {
        let lock_path = project_dir
            .ancestors()
            .map(|path| path.join("Cargo.lock"))
            .find(|path| path.is_file())
            .ok_or_else(|| {
                anyhow::anyhow!("Cargo.lock is missing and --locked/--frozen was specified")
            })?;
        let lock = super::lockfile::CargoLock::from_file(&lock_path)?;
        if !lock.validate_manifest_compatibility(&manifest_path)? {
            anyhow::bail!(
                "Cargo.lock is incompatible with the manifest and --locked/--frozen was specified"
            );
        }
    }

    // Fast build lock pre-flight check: if zero project files changed, return in microsecond time.
    // Strictly restricted to Build and Check modes. In Test mode, test execution cannot be
    // cached by fast-lock because tests have runtime inputs and assertions that must be executed.
    // `--timings` reports the units of a real run, so it does not take the lock's answer.
    if !opt.no_cache
        && fast_lock_enabled(opt)
        && !crate::core::unit_timings::is_enabled()
        && matches!(
            opt.mode,
            super::types::BuildMode::Build | super::types::BuildMode::Check
        )
    {
        let lock_start = std::time::Instant::now();
        let (freshness, root_env, root_link_args) =
            FastBuildLock::check_freshness_with_runtime_context(
                &FreshnessCheckArgs {
                    project_dir,
                    profile,
                    package: &opt.package,
                    features: &opt.features,
                    no_default_features: opt.no_default_features,
                    all_features: opt.all_features,
                    toolchain_version: &toolchain.version,
                },
                Some(&target_dir),
                Some(&options_hash),
                true,
            );

        match freshness {
            FreshnessResult::Fresh {
                action_count,
                root_binary,
                stderr,
            } => {
                let dur = lock_start.elapsed();
                logger.record_phase(
                    "lock_check",
                    dur,
                    &format!("Fast build lock HIT: {} actions up-to-date", action_count),
                );
                let _ = logger.write_trace(profile, 0, "Fast lock hit (0ms no-op)");
                crate::core::build_report::set_counts(0, 0, action_count, true);
                crate::core::build_report::set_phases(phase_times(&logger));
                if !opt.quiet {
                    eprintln!(
                        "[mitts::stats] compiled=0 cached=0 tainted=0 total={} fast_lock=1",
                        action_count
                    );
                }
                if std::env::var("MITTS_STATS").as_deref() == Ok("json") {
                    eprintln!(
                        r#"{{"compiled": 0, "cached": 0, "total": {}, "fast_lock": 1}}"#,
                        action_count
                    );
                }

                if let Some(ref ref_stderr) = stderr {
                    if !ref_stderr.is_empty() {
                        if let Some(ref cb) = opt.progress {
                            cb.0(BuildProgressEvent::CompilerMessage(ref_stderr.clone()));
                        }
                    }
                }

                let mut actions = Vec::new();
                if let Some(ref bin) = root_binary {
                    actions.push(Action {
                        id: "root-bin".to_string(),
                        kind: ActionKind::CompileBin,
                        description: format!("Existing bin {}", bin.display()),
                        toolchain: toolchain.clone(),
                        inputs: Vec::new(),
                        outputs: vec![bin.clone()],
                        args: Vec::new(),
                        env: root_env,
                        dependencies: Vec::new(),
                    });
                }
                let mut unit_link_args = BTreeMap::new();
                if !root_link_args.is_empty() {
                    unit_link_args.insert("root-bin".to_string(), root_link_args);
                }
                let plan = BuildPlan {
                    actions,
                    target_directory: target_dir,
                    artifacts: Default::default(),
                    unit_cfgs: Default::default(),
                    unit_link_args,
                    ..Default::default()
                };
                let result = ActionResult {
                    action_id: "fast-lock-hit".to_string(),
                    exit_code: 0,
                    success: true,
                    stdout: String::new(),
                    stderr: stderr.unwrap_or_default(),
                    cached: true,
                };
                return Ok((plan, result));
            }
            FreshnessResult::Stale(ref reason) => {
                let dur = lock_start.elapsed();
                logger.record_phase("lock_check", dur, &format!("Lock miss / stale: {}", reason));
            }
        }
    }

    let is_verbose = !opt.quiet && (opt.verbose > 0 || std::env::var("MITTS_VERBOSE").is_ok());
    if is_verbose {
        println!(
            "[mitts::plan] Planning compilation from {}",
            manifest_path.display()
        );
    }

    fn packages(plan: &super::types::EffectivePlanExplanation) -> impl Iterator<Item = &Path> {
        let units = plan.units.iter();
        units.filter_map(|unit| unit.manifest_path.parent())
    }
    let explanation = logger.measure("plan", "native manifest & lockfile planning", || {
        let plan = explain_plan(opt)?;
        match copies.plan_is_wrong(packages(&plan)) {
            true => explain_plan(opt),
            false => Ok(plan),
        }
    })?;

    if !opt.quiet && crate::core::verbosity::level() < 2 {
        let mut shown = std::collections::HashSet::new();
        for unit in &explanation.units {
            if shown.insert(&unit.package_id) {
                if let Some(reason) = unit
                    .manifest_path
                    .parent()
                    .and_then(super::registry_copy_manifest::edited_reason)
                {
                    eprintln!(
                        "[mitts] {}: edited copy ({reason}), not shared",
                        unit.package_id
                    );
                }
            }
        }
    }
    if is_verbose {
        println!(
            "[mitts::plan] Planned {} units. Deriving action keys...",
            explanation.units.len()
        );
    }

    let key_deriver = logger.measure("keys", "Action key derivation and input hashing", || {
        super::key::derive_unit_action_key_context(opt, &explanation)
    })?;
    let unit_keys = (*key_deriver.initial_base_keys).clone();

    if is_verbose {
        println!(
            "[mitts::dag] Starting parallel DAG execution for {} units...",
            unit_keys.len()
        );
    }

    let built = logger.measure("compile", "native parallel rustc DAG execution", || {
        super::dag_runner::run_native_dag_build(opt, &explanation, &key_deriver)
    });
    // The executables of `mitts test` run first (`target_versions::TestRun`).
    let runs_next = opt.mode == super::types::BuildMode::Test
        && built.as_ref().is_ok_and(|(_, result)| result.success);
    let _cleaned = (!runs_next).then(|| Cleaned(target_dir.clone()));
    let succeeded = built.as_ref().is_ok_and(|(_, result)| result.success);
    copies.end(succeeded.then(|| packages(&explanation)));
    let (plan, result) = built?;
    crate::core::build_report::set_phases(phase_times(&logger));

    record_state_and_trace(
        project_dir,
        &target_dir,
        &options_hash,
        profile,
        opt,
        &explanation,
        &toolchain,
        &plan,
        &result,
        &mut logger,
    );

    Ok((plan, result))
}

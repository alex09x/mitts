/*
 * Mitts Build — Rust build orchestration
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::types::{EffectivePlanExplanation, RustBuildOptions};
use crate::core::action::{ActionKind, ActionResult, BuildPlan};
use crate::core::build_lock::{FastBuildLock, RecordStateArgs, RecordStateOptions};
use crate::core::build_logger::BuildLogger;
use std::path::{Path, PathBuf};

pub(super) fn phase_times(logger: &BuildLogger) -> Vec<(String, std::time::Duration)> {
    logger
        .phases()
        .iter()
        .map(|p| (p.name.clone(), p.duration))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_state_and_trace(
    project_dir: &Path,
    target_dir: &Path,
    options_hash: &str,
    profile: &str,
    opt: &RustBuildOptions,
    explanation: &EffectivePlanExplanation,
    toolchain: &crate::core::action::ToolchainInfo,
    plan: &BuildPlan,
    result: &ActionResult,
    logger: &mut BuildLogger,
) {
    if result.success
        && !opt.no_cache
        && fast_lock_enabled(opt)
        && matches!(
            opt.mode,
            super::super::types::BuildMode::Build | super::super::types::BuildMode::Check
        )
    {
        let mut outputs = Vec::new();
        let mut bin_candidates = Vec::new();
        for action in &plan.actions {
            for out in &action.outputs {
                outputs.push(out.clone());
            }
            if action.kind == ActionKind::CompileBin {
                if let Some(first) = action.outputs.first() {
                    bin_candidates.push(first.clone());
                }
            }
        }
        bin_candidates.sort();
        let root_binary = if let Some(req_bin) = opt.bin_targets.first() {
            bin_candidates
                .iter()
                .find(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.trim_end_matches(".exe") == req_bin)
                })
                .cloned()
                .or_else(|| bin_candidates.into_iter().next())
        } else {
            bin_candidates.into_iter().next()
        };
        let mut extra_pkg_dirs: Vec<PathBuf> = Vec::new();
        let ws_root =
            super::super::compiler_resolve::find_workspace_root(&explanation.manifest_path);
        if ws_root != project_dir {
            extra_pkg_dirs.push(ws_root);
        }
        for unit in &explanation.units {
            if super::super::unit_inputs::is_mutable_unit(unit) {
                let pkg_dir = super::super::key_flags::resolve_unit_pkg_dir(unit);
                if pkg_dir != project_dir && !extra_pkg_dirs.contains(&pkg_dir) {
                    extra_pkg_dirs.push(pkg_dir);
                }
            }
        }

        let root_binary_env = root_binary.as_ref().and_then(|rb| {
            plan.actions
                .iter()
                .find(|a| a.outputs.contains(rb))
                .map(|a| &a.env)
        });
        let mut root_binary_link_args: Vec<String> = plan
            .unit_link_args
            .values()
            .flat_map(|v| v.iter().cloned())
            .collect();
        for art in plan.artifacts.values() {
            if let Some(parent) = art.parent() {
                root_binary_link_args.push(format!("-L{}", parent.display()));
            }
        }
        if opt.native && !plan.artifacts.is_empty() {
            let root = crate::core::cache_root::resolve(opt.cache_dir.as_deref());
            let target = super::super::key_flags::resolve_effective_target_triple(opt, toolchain);
            let cas_artifacts =
                crate::core::cache_namespace::Namespace::for_version(&target, &toolchain.version)
                    .path(&root)
                    .join("cas")
                    .join("artifacts");
            root_binary_link_args.push(format!("-L{}", cas_artifacts.display()));
        }

        let is_impure = |unit| super::super::key_flags::unit_has_impure_proc_macro(unit, None);
        let mut impure = explanation.units.iter().map(is_impure);

        let _ = FastBuildLock::record_state_with_options(
            &RecordStateArgs {
                project_dir,
                profile,
                package: &opt.package,
                features: &opt.features,
                no_default_features: opt.no_default_features,
                all_features: opt.all_features,
                toolchain_version: &toolchain.version,
                action_count: plan.actions.len(),
                root_binary,
                outputs: &outputs,
                stderr: if result.stderr.is_empty() {
                    None
                } else {
                    Some(&result.stderr)
                },
            },
            &RecordStateOptions {
                target_dir: Some(target_dir),
                options_hash: Some(options_hash),
                extra_package_dirs: &extra_pkg_dirs,
                tracked_extra_files: Some(&plan.tracked_extra_files),
                tracked_env_vars: Some(&plan.tracked_env_vars),
                has_impure_macros: impure.any(|is_impure| is_impure.unwrap_or(true)),
                has_complete_inputs: !plan.inputs_incomplete,
                root_binary_env,
                root_binary_link_args: &root_binary_link_args,
            },
        );
    }
    let outcome = if result.success {
        "Build completed successfully"
    } else {
        "Build failed"
    };
    let _ = logger.write_trace(profile, result.exit_code, outcome);
}

/// The fast build lock is on by default only for the default cache root: an isolated
/// `--cache-dir` (tests, benchmarks) opts out unless `RustBuildOptions::fast_lock` or
/// `MITTS_FAST_LOCK=1` says otherwise.
pub(super) fn fast_lock_enabled(opt: &RustBuildOptions) -> bool {
    // The lock verifies only target/ outputs; a rustc wrapper's declared outputs live
    // elsewhere and must be restored by the DAG on every build (issue 91).
    if super::super::wrapper_outputs::declared_dir().is_some() {
        return false;
    }
    // JSON messages name the files of every unit, and a hit of the lock looks at none.
    if opt.json_diagnostics {
        return false;
    }
    opt.fast_lock
        .or_else(|| {
            std::env::var("MITTS_FAST_LOCK")
                .ok()
                .map(|v| !matches!(v.trim(), "" | "0" | "false"))
        })
        .unwrap_or(opt.cache_dir.is_none())
}

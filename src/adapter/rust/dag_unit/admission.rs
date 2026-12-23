// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{acquire_unit_job_token, lock, ExecutionContext, LockMode, PlannedCompilationUnit};
use crate::adapter::rust::{
    self,
    dag_cache::restore,
    dag_unit_build_script::{keys::PreCompileKeyInfo, BuildScriptOutcome},
};
use anyhow::Result;

pub(super) struct Admission<'a> {
    pub state: lock::UnitMissAdmission<'a>,
    pub script: BuildScriptOutcome<'a>,
    pub keys: PreCompileKeyInfo,
}

pub(super) fn prepare<'a>(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext<'a>,
    lock_mode: LockMode,
    clean_crate: &str,
    is_executable: bool,
) -> Result<Admission<'a>> {
    let has_build_script = rust::unit_env::unit_has_build_script(unit);
    let t_bs = std::time::Instant::now();
    // `_holder_release` owns the build script's staging lock (it may be this unit's stable
    // directory) and releases it on every return, including a cache hit.
    let (current_directives, staging_dir_holder, mut retained_job, _holder_release) =
        rust::dag_unit_build_script::run_build_script_if_needed(unit, clean_crate, ctx)?;
    if retained_job.is_none() {
        crate::core::cache_phase::resume();
    }
    if has_build_script {
        crate::core::metrics::record_build_script_duration(t_bs.elapsed());
    }

    let t_key = std::time::Instant::now();
    let pre_key_info = rust::dag_unit_build_script::prepare_unit_build_script_keys(
        unit,
        action_key,
        ctx,
        current_directives.as_ref(),
        staging_dir_holder.as_ref(),
    );
    crate::core::metrics::record_unit_key_duration(t_key.elapsed());
    let effective_action_key = pre_key_info.effective_action_key.clone();

    // Only the lock holder should query S3. Followers recheck the local store
    // first, and a remote miss spends its retry budget just once.
    let try_restore = |allow_remote| -> Result<bool> {
        let t0 = std::time::Instant::now();
        let restored = restore(
            unit,
            &effective_action_key,
            ctx,
            is_executable,
            current_directives.as_ref(),
            pre_key_info.build_purity_opt.as_ref(),
            allow_remote,
        )? || match pre_key_info.ws_fallback_key.as_deref() {
            Some(fb_key) => restore(
                unit,
                fb_key,
                ctx,
                is_executable,
                current_directives.as_ref(),
                pre_key_info.build_purity_opt.as_ref(),
                false,
            )?,
            None => false,
        };
        if restored {
            crate::core::metrics::record_restore_duration(t0.elapsed());
            if let Some(ref p) = staging_dir_holder {
                rust::debug_map::objects::remove_staging(p);
            }
            return Ok(true);
        }
        crate::core::metrics::record_restore_miss_duration(t0.elapsed());
        Ok(false)
    };

    // 1. Check Action Cache (read phase)
    let restored = try_restore(false)?;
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
    let state = if restored {
        lock::UnitMissAdmission::Restored
    } else {
        let lock_action_key = if rust::unit_inputs::is_mutable_unit(unit) {
            rust::dag_unit_publish::single_flight_action_key(
                ctx.ac.root(),
                &effective_action_key,
                &rust::compiler::find_workspace_root(&unit.manifest_path),
            )
        } else {
            effective_action_key.clone()
        };
        let lock_path = ctx.ac.lock_path(&rust::single_flight::single_flight_key(
            unit,
            &lock_action_key,
        ));
        let eager_reservation = ctx.jobserver.is_some_and(|js| js.has_implicit_token());
        lock::admit_unit_compilation(
            &lock_path,
            lock_mode,
            eager_reservation,
            retained_job.take(),
            || try_restore(true),
            || acquire_unit_job_token(ctx),
        )?
    };
    Ok(Admission {
        state,
        keys: pre_key_info,
        script: (
            current_directives,
            staging_dir_holder,
            retained_job,
            _holder_release,
        ),
    })
}

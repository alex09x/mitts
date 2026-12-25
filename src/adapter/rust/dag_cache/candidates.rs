// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{BuildScriptDirectives, ExecutionContext, PlannedCompilationUnit};
use crate::adapter::rust;
use std::path::Path;

pub(super) fn keys(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    current_directives: Option<&BuildScriptDirectives>,
    purity: Option<&rust::build_script_purity::BuildScriptPurity>,
    is_mutable: bool,
) -> Vec<String> {
    let ws_root = if is_mutable {
        Some(rust::compiler::find_workspace_root(&unit.manifest_path))
    } else {
        None
    };
    let current_ws_hash = ws_root
        .as_ref()
        .map(|r| crate::core::hash::Sha256::digest(r.to_string_lossy().as_bytes()));

    let mut candidate_keys = Vec::new();
    if is_mutable || rust::user_env::reads(unit) {
        if let Ok(Some(manifest)) = ctx.ac.get_manifest(action_key) {
            let has_build = rust::unit_env::unit_has_build_script(unit);
            if has_build && current_directives.is_none() {
                return Vec::new();
            }
            let mut unit_env = rust::unit_env::compute_unit_rustc_env_with_target(
                unit,
                current_directives,
                None,
                Some(ctx.target_dir),
                ctx.opt.release,
            );
            let out_dir = current_directives.and_then(|d| d.out_dir.as_deref());
            if has_build {
                let purity_hash = purity.map(|p| p.out_dir_hash.as_str());
                if let Some(h) = purity_hash {
                    unit_env.insert("OUT_DIR".to_string(), h.to_string());
                } else if let (Some(d), Some(out)) = (current_directives, out_dir) {
                    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
                    let empty_refs = std::collections::HashSet::new();
                    if let Ok(p) =
                        rust::build_script_purity::assess_build_script_purity_with_dep_info(
                            pkg_dir,
                            ws_root.as_deref(),
                            out,
                            Some(ctx.target_dir),
                            Some(ctx.cas.root()),
                            d,
                            Some(&empty_refs),
                        )
                    {
                        unit_env.insert("OUT_DIR".to_string(), p.out_dir_hash);
                    }
                }
            }
            if let Some(matched_res_key) =
                manifest.find_matching_entry(ws_root.as_deref(), Some(&unit_env), out_dir)
            {
                if let Some(matched_entry) = manifest
                    .entries
                    .iter()
                    .find(|e| e.result_key == matched_res_key)
                {
                    rust::dag_unit_publish::record_extra_inputs_in_ctx(
                        ctx,
                        ws_root.as_deref(),
                        out_dir,
                        &matched_entry.extra_inputs,
                    );
                }
                candidate_keys.push(matched_res_key.clone());
                if let Some(ref h) = current_ws_hash {
                    candidate_keys.push(format!("{}:ws_leak:{}", matched_res_key, h));
                }
            }
        }
    } else {
        candidate_keys.push(action_key.to_string());
    }
    candidate_keys
}

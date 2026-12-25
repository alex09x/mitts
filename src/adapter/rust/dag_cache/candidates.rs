// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{BuildScriptDirectives, ExecutionContext, PlannedCompilationUnit};
use crate::adapter::rust;
use std::path::Path;

/// The keys of results whose inputs beside `action_key` are as they were.
pub(super) fn keys(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    current_directives: Option<&BuildScriptDirectives>,
    purity: Option<&rust::build_script_purity::BuildScriptPurity>,
    is_mutable: bool,
) -> Vec<String> {
    let Ok(Some(manifest)) = ctx.ac.get_manifest(action_key) else {
        return Vec::new();
    };
    let has_build = rust::unit_env::unit_has_build_script(unit);
    if has_build && current_directives.is_none() {
        return Vec::new();
    }
    let ws_root = is_mutable.then(|| rust::compiler::find_workspace_root(&unit.manifest_path));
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
            if let Ok(p) = rust::build_script_purity::assess_build_script_purity_with_dep_info(
                pkg_dir,
                ws_root.as_deref(),
                out,
                Some(ctx.target_dir),
                Some(ctx.cas.root()),
                d,
                Some(&empty_refs),
            ) {
                unit_env.insert("OUT_DIR".to_string(), p.out_dir_hash);
            }
        }
    }
    let matched = manifest.find_matching_entry(ws_root.as_deref(), Some(&unit_env), out_dir);
    let Some(key) = matched else {
        return Vec::new();
    };
    if let Some(entry) = manifest.entries.iter().find(|e| e.result_key == key) {
        rust::dag_unit_publish::record_extra_inputs_in_ctx(
            ctx,
            ws_root.as_deref(),
            out_dir,
            &entry.extra_inputs,
        );
    }
    let of_root = ws_root.map(|root| {
        let root = crate::core::hash::Sha256::digest(root.to_string_lossy().as_bytes());
        format!("{key}:ws_leak:{root}")
    });
    [Some(key), of_root].into_iter().flatten().collect()
}

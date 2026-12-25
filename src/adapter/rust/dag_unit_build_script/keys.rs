/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::rust::build_script_directives::in_package::IN_PACKAGE;
use crate::adapter::rust::build_script_directives::BuildScriptDirectives;
use crate::adapter::rust::build_script_purity::BuildScriptPurity;
use crate::adapter::rust::dag_cache::ExecutionContext;
use crate::adapter::rust::types::PlannedCompilationUnit;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(crate) struct PreCompileKeyInfo {
    pub effective_action_key: String,
    pub ws_fallback_key: Option<String>,
    pub build_purity_opt: Option<BuildScriptPurity>,
}

pub(crate) fn prepare_unit_build_script_keys(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    current_directives: Option<&BuildScriptDirectives>,
    staging_dir_holder: Option<&PathBuf>,
) -> PreCompileKeyInfo {
    let natives = ctx
        .natives
        .map(|natives| natives.of_unit(unit, current_directives));
    let natives = natives.unwrap_or_default();
    if let Some(files) = ctx
        .tracked_extra_files
        .filter(|_| !natives.watched.is_empty())
    {
        files.lock().unwrap().extend(natives.watched);
    }
    let natives = natives.key;
    // A writable OUT_DIR (`scratch`) changes as other build scripts write into it: its key is
    // the directory, not the contents.
    if let Some(d) = current_directives
        .filter(|_| crate::adapter::rust::writable_out_dir::needs_writable_out_dir(unit))
    {
        if let Some(out) = d.out_dir.as_deref() {
            return PreCompileKeyInfo {
                effective_action_key: crate::adapter::rust::writable_out_dir::action_key(
                    action_key,
                    &super::reads::compile_hash(unit, d, &natives),
                    out,
                ),
                ws_fallback_key: None,
                build_purity_opt: None,
            };
        }
    }
    let mut build_purity_opt = None;
    let ws_root = match unit.is_workspace {
        true => crate::adapter::rust::compiler::find_workspace_root(&unit.manifest_path),
        false => ctx
            .target_dir
            .parent()
            .unwrap_or(ctx.target_dir)
            .to_path_buf(),
    };

    if let Some((d, out_dir_to_scan)) = current_directives.and_then(|directives| {
        directives
            .out_dir
            .as_deref()
            .or_else(|| staging_dir_holder.map(|path| path.as_path()))
            .map(|out| (directives, out))
    }) {
        let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
        let empty_refs = std::collections::HashSet::new();
        let assess = || {
            crate::adapter::rust::build_script_purity::assess_build_script_purity_with_dep_info(
                pkg_dir,
                Some(&ws_root),
                out_dir_to_scan,
                Some(ctx.target_dir),
                Some(ctx.cas.root()),
                d,
                Some(&empty_refs),
            )
            .ok()
        };
        // A result in the store does not change; a staging directory is the unit's own.
        let in_store = d.out_dir.is_some() && staging_dir_holder.is_none();
        build_purity_opt = match ctx.script_results.filter(|_| in_store) {
            Some(results) => {
                let hash = d.compute_compile_hash();
                let of = format!("{out_dir_to_scan:?}\n{pkg_dir:?}\n{ws_root:?}\n{hash}");
                results.purity(&of, assess)
            }
            None => assess(),
        };
    }

    if let Some(d) = current_directives {
        let bd = super::reads::compile_hash(unit, d, &natives);
        let ws_hash = crate::core::hash::Sha256::digest(ws_root.to_string_lossy().as_bytes());
        let ws_key = format!("{action_key}:bd:{bd}:ws:{ws_hash}");
        if let Some(ref purity) = build_purity_opt {
            if purity.is_pure {
                PreCompileKeyInfo {
                    effective_action_key: format!(
                        "{action_key}:bd:{bd}:out:{}",
                        purity.out_dir_hash
                    ),
                    ws_fallback_key: Some(ws_key),
                    build_purity_opt,
                }
            } else {
                let reason = purity.reason.as_deref().unwrap_or("unknown");
                if crate::core::verbosity::level() >= 1 {
                    eprintln!(
                        "[mitts::purity] Unit '{}' marked impure: {reason}",
                        unit.unit_id()
                    );
                }
                PreCompileKeyInfo {
                    effective_action_key: ws_key,
                    ws_fallback_key: None,
                    build_purity_opt,
                }
            }
        } else {
            PreCompileKeyInfo {
                effective_action_key: format!("{action_key}:bd:{bd}"),
                ws_fallback_key: None,
                build_purity_opt,
            }
        }
    } else {
        PreCompileKeyInfo {
            effective_action_key: super::reads::key_without_script(action_key, &natives),
            ws_fallback_key: None,
            build_purity_opt,
        }
    }
}

pub(crate) fn finalize_post_rustc_purity(
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    ctx: &ExecutionContext,
    current_directives: Option<&BuildScriptDirectives>,
    staging_dir: &Path,
    pre_info: &PreCompileKeyInfo,
) -> (
    String,
    Option<super::super::build_script_purity::BuildScriptPurity>,
) {
    if let (Some(d), Some(pre_purity)) = (current_directives, pre_info.build_purity_opt.as_ref()) {
        if pre_purity.is_pure {
            let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
            let ws_root = match unit.is_workspace {
                true => super::super::compiler::find_workspace_root(&unit.manifest_path),
                false => ctx
                    .target_dir
                    .parent()
                    .unwrap_or(ctx.target_dir)
                    .to_path_buf(),
            };
            let out_dir_to_scan = d.out_dir.as_deref().unwrap_or(staging_dir);
            let ref_files = super::super::build_script_purity::extract_out_dir_files_from_dep_info(
                staging_dir,
                out_dir_to_scan,
                clean_crate,
                Some(&ws_root),
            );
            if let Ok(post_purity) =
                super::super::build_script_purity::assess_build_script_purity_with_dep_info(
                    pkg_dir,
                    Some(&ws_root),
                    out_dir_to_scan,
                    Some(ctx.target_dir),
                    Some(ctx.cas.root()),
                    d,
                    ref_files.as_ref(),
                )
            {
                if !post_purity.is_pure {
                    let reason = post_purity.reason.as_deref().unwrap_or("unknown");
                    if crate::core::verbosity::level() >= 1 {
                        eprintln!(
                            "[mitts::purity] Unit '{}' marked impure: {reason}",
                            unit.unit_id()
                        );
                    }
                    let fb_key = pre_info
                        .ws_fallback_key
                        .clone()
                        .unwrap_or_else(|| pre_info.effective_action_key.clone());
                    if let Ok(toml_str) = toml::to_string(d) {
                        let meta_dir = ctx.cas.root().join("metadata");
                        let safe_meta_key = crate::core::action_cache::safe_key_file_name(&fb_key);
                        let path =
                            crate::core::cache_layout::path(&meta_dir, &safe_meta_key, ".toml");
                        let _ = crate::core::cache_layout::prepare(&path)
                            .and_then(|_| fs::write(path, toml_str));
                    }
                    return (fb_key, Some(post_purity));
                }
                return (pre_info.effective_action_key.clone(), Some(post_purity));
            }
        }
    }
    (
        pre_info.effective_action_key.clone(),
        pre_info.build_purity_opt.clone(),
    )
}

/// Records what the script says to the units that depend on `unit`.
pub(super) fn register_directives_in_ctx(
    unit: &PlannedCompilationUnit,
    directives: &BuildScriptDirectives,
    ctx: &ExecutionContext,
) {
    let dep_vars = directives.dep_env_vars();
    if !dep_vars.is_empty() {
        let mut all_meta = ctx.dep_build_metadata.lock().unwrap();
        all_meta.insert(unit.unit_id(), dep_vars.clone());
        all_meta.insert(unit.package_name.clone(), dep_vars);
    }
}

/// Records what the script watches for the next command's check that nothing has changed.
pub(super) fn register_watched_in_ctx(
    unit: &PlannedCompilationUnit,
    directives: &BuildScriptDirectives,
    ctx: &ExecutionContext,
) {
    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
    let compiled_with = || directives.script_inputs.iter();
    if let Some(env_map) = ctx.tracked_env_vars {
        // Without `[env]` of the configuration files, which are looked at by themselves.
        let read = compiled_with().filter_map(|(input, _)| input.strip_prefix("env:"));
        let watched = directives.rerun_if_env_changed.iter().map(String::as_str);
        let names = watched.chain(read);
        let state = names.map(|name| (name.to_string(), std::env::var(name).ok()));
        env_map.lock().unwrap().extend(state);
    }
    if let Some(files_map) = ctx.tracked_extra_files {
        let mut guard = files_map.lock().unwrap();
        let watched = directives.rerun_if_changed_hashes.iter();
        let watched = watched.filter(|(_, digest)| *digest != IN_PACKAGE);
        for (file_rel, expected_hash) in watched {
            let fpath = if Path::new(file_rel).is_absolute() {
                PathBuf::from(file_rel)
            } else {
                pkg_dir.join(file_rel)
            };
            guard.insert(fpath, expected_hash.clone());
        }
        // Those in the package are among the sources, or do not change.
        let is_outside = |file: &str| {
            let mut parts = Path::new(file).components();
            Path::new(file).is_absolute() || parts.any(|part| part == Component::ParentDir)
        };
        let files = compiled_with().filter(|(input, _)| !input.starts_with("env:"));
        for (file, digest) in files.filter(|(file, _)| is_outside(file)) {
            guard.insert(pkg_dir.join(file), digest.clone());
        }
    }
}

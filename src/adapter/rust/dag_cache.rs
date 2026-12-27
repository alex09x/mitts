/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::build_script::BuildScriptDirectives;
use super::manifest::CargoToml;
use super::types::{BuildProgressEvent, PlannedCompilationUnit};
use crate::core::action::{Action, ActionKind};
use anyhow::Result;
use std::fs;
mod candidates;
use super::dag_unit_publish::wasm;

pub use super::dag_unit::context::*;

/// Checks the Action Cache and restores binary or dependency rlibs from CAS if valid.
/// Returns Ok(true) if restored from cache, Ok(false) otherwise.
pub fn try_restore_from_cache(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    is_bin: bool,
) -> Result<bool> {
    try_restore_from_cache_with_directives(unit, action_key, ctx, is_bin, None)
}

/// Checks the Action Cache using explicitly supplied build script directives for the current run.
pub fn try_restore_from_cache_with_directives(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    is_bin: bool,
    current_directives: Option<&BuildScriptDirectives>,
) -> Result<bool> {
    try_restore_from_cache_with_directives_and_purity(
        unit,
        action_key,
        ctx,
        is_bin,
        current_directives,
        None,
    )
}

/// Checks the Action Cache using explicitly supplied build script directives and precomputed purity for the current run.
pub fn try_restore_from_cache_with_directives_and_purity(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    is_bin: bool,
    current_directives: Option<&BuildScriptDirectives>,
    purity: Option<&super::build_script_purity::BuildScriptPurity>,
) -> Result<bool> {
    restore(
        unit,
        action_key,
        ctx,
        is_bin,
        current_directives,
        purity,
        false,
    )
}

pub(super) fn restore(
    unit: &PlannedCompilationUnit,
    action_key: &str,
    ctx: &ExecutionContext,
    is_bin: bool,
    current_directives: Option<&BuildScriptDirectives>,
    purity: Option<&super::build_script_purity::BuildScriptPurity>,
    allow_remote: bool,
) -> Result<bool> {
    if !ctx.is_cache_enabled || action_key.contains(":unhashable:") {
        return Ok(false);
    }
    let is_mutable = super::unit_inputs::is_mutable_unit(unit);
    let candidates = || {
        candidates::keys(
            unit,
            action_key,
            ctx,
            current_directives,
            purity,
            is_mutable,
        )
    };
    // A crate from a registry seldom has more inputs than its key says.
    let candidate_keys = match is_mutable {
        true => candidates(),
        false => vec![action_key.to_string()],
    };

    if candidate_keys.is_empty() {
        if std::env::var_os("MITTS_LOG_KEYS").is_some() {
            eprintln!(
                "[mitts::restore_refused] {} no manifest entry matches this workspace and environment",
                unit.unit_id()
            );
        }
        return Ok(false);
    }

    // A check of a unit for the target needs no more than its metadata.
    let metadata_only = !is_bin
        && !unit.for_host
        && matches!(
            ctx.opt.mode,
            crate::adapter::BuildMode::Check | crate::adapter::BuildMode::Clippy
        );
    let needs_library = !is_bin && !metadata_only && unit.library_example.is_empty();
    // Nothing links a crate that is only a static library, but it has to be there.
    let only_static = unit.kind.split(',').all(|kind| kind.trim() == "staticlib");
    let in_store = |o: &crate::core::action_cache::CachedOutput| {
        fs::metadata(ctx.cas.object_path(&o.cas_hash)).is_ok_and(|m| m.len() == o.file_size)
    };
    let find = |keys: Vec<String>| {
        super::dag_unit_publish::check_entry::find(ctx.ac, keys, metadata_only, |entry| {
            entry.outputs.iter().all(in_store)
        })
    };
    let found = find(candidate_keys);
    let found = found.or_else(|| find((!is_mutable).then(candidates)?));
    let (effective_key, mut matched_entry) = match found {
        Some((key, entry)) => (key, Some(entry)),
        None => (action_key.to_string(), None),
    };

    // With MITTS_LOG_KEYS: why an entry that exists was not restored.
    let refuse = |reason: &str| -> Result<bool> {
        if std::env::var_os("MITTS_LOG_KEYS").is_some() {
            eprintln!("[mitts::restore_refused] {} {reason}", unit.unit_id());
        }
        Ok(false)
    };
    if super::remote::portable_root(unit).is_some()
        && !is_mutable
        && matched_entry.as_ref().is_some_and(|entry| {
            entry.outputs.iter().any(|o| {
                !fs::metadata(ctx.cas.object_path(&o.cas_hash))
                    .is_ok_and(|m| m.len() == o.file_size)
                    || !ctx.cas.verify_object(&o.cas_hash).unwrap_or(false)
            })
        })
    {
        matched_entry = None;
    }
    let mut entry = match matched_entry {
        Some(e) => e,
        None if allow_remote => match super::remote::lookup(ctx, unit, action_key) {
            Some(entry) => entry,
            None => return refuse("no entry under the candidate keys"),
        },
        None => return refuse("no entry under the candidate keys"),
    };
    if let super::debug_map::DebugMap::Kept(dir) = super::debug_map::of(ctx, unit) {
        if !super::debug_map::objects::are_there(&dir, &entry.outputs) {
            return refuse("the objects its debug map names are gone");
        }
    }
    // This project uses the entry too: GC must not see it as only another project's.
    ctx.ac.record_scope(
        &entry,
        crate::core::action_cache::target_scope(&unit.manifest_path),
    );
    // A rustc wrapper's declared outputs travel with the entry; the rest of the restore
    // sees rustc's outputs only. They are validated with the entry and placed only once
    // rustc's outputs were restored, so a rejected entry never writes them.
    let (rustc_outputs, wrapper_outputs) = super::wrapper_outputs::split(&entry.outputs);
    // Split debug info the same way: restored beside rustc's outputs, never bound into them.
    let (rustc_outputs, debuginfo_outputs) = super::split_debuginfo::split(&rustc_outputs);
    entry.outputs = rustc_outputs;
    // Keep a final WebAssembly module out of Rust dependency staging. Older
    // mixed rlib/cdylib entries may have an rlib but lack the module.
    let module = if let Some(path) = wasm::required(unit, ctx) {
        let Some(index) = entry.outputs.iter().position(|o| o.relative_path == path) else {
            return refuse("missing WebAssembly cdylib");
        };
        let module = entry.outputs.remove(index);
        if module.file_size < 8 || !ctx.cas.verify_object(&module.cas_hash).unwrap_or(false) {
            return refuse("invalid WebAssembly cdylib");
        }
        Some(module)
    } else {
        None
    };
    let wrapper_outputs_present = (wrapper_outputs.is_empty()
        || super::wrapper_outputs::declared_dir().is_some())
        && wrapper_outputs.iter().all(in_store);
    if !wrapper_outputs_present
        || !super::split_debuginfo::valid_entry(&debuginfo_outputs)
        || !debuginfo_outputs.iter().all(in_store)
    {
        return refuse("wrapper or split-debuginfo outputs missing from the store");
    }
    let res_key = effective_key
        .split(":ws_leak:")
        .next()
        .unwrap_or(&effective_key)
        .to_string();
    let artifact_key = super::dag_unit_publish::artifact_disambiguator(&res_key, None);

    let module_only = module.is_some() && unit.kind == "cdylib";
    let needs_example = !metadata_only && !unit.library_example.is_empty();
    let mut valid = module_only
        || !entry.outputs.is_empty()
            && (!needs_example || entry.outputs.iter().any(super::library_example::is_file))
            && (!needs_library
                || entry.outputs.iter().any(|o| match only_static {
                    true => super::artifact_kind::is_static(&o.relative_path),
                    false => super::artifact_kind::is_linkable(&o.relative_path),
                }));
    for out in &entry.outputs {
        if fs::metadata(ctx.cas.object_path(&out.cas_hash))
            .map(|m| m.len() != out.file_size)
            .unwrap_or(true)
        {
            valid = false;
            break;
        }
    }

    let safe_eff = crate::core::action_cache::safe_key_file_name(&effective_key);
    let meta_dir = ctx.cas.root().join("metadata");
    let eff_meta = crate::core::cache_layout::path(&meta_dir, &safe_eff, ".toml");
    let meta_path = if eff_meta.is_file() {
        eff_meta
    } else {
        let safe_act = crate::core::action_cache::safe_key_file_name(action_key);
        crate::core::cache_layout::path(&meta_dir, &safe_act, ".toml")
    };
    let pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let has_links = pkg_toml.package.as_ref().is_some_and(|p| p.links.is_some());
    // Only a local compile writes the record; a library from S3 has none, but its script ran.
    if has_links && current_directives.is_none() && !meta_path.is_file() {
        return Ok(false);
    }

    if valid {
        if is_bin {
            let profile_name = &crate::adapter::rust::profile::profile_dir(ctx.opt.release);
            let dest_bin = super::dag_unit_publish::unit_dest_binary(unit, ctx, profile_name);
            for out in &entry.outputs {
                if out.executable {
                    let rel_dest = ctx.target_dir.join(&out.relative_path);
                    let rel_key = out.relative_path.to_string_lossy();
                    if crate::core::target_index::check_or_restore(
                        ctx.target_index,
                        ctx.cas,
                        &out.cas_hash,
                        &rel_dest,
                        &rel_key,
                        true,
                    )
                    .is_err()
                    {
                        return refuse("executable could not be placed in the target directory");
                    }

                    if rel_dest != dest_bin {
                        let _ = crate::core::link_intra_workspace(
                            &rel_dest,
                            &dest_bin,
                            &[ctx.target_dir],
                            true,
                        );
                    }
                    break;
                }
            }
        } else if !unit.library_example.is_empty() {
            for out in &entry.outputs {
                if super::library_example::is_file(out)
                    && super::library_example::place(ctx, out).is_err()
                {
                    return refuse("the example could not be placed in the target directory");
                }
            }
        } else if super::build_deps::is_importable_crate_unit(unit)
            && !super::build_deps::restore_importable_unit_outputs(
                ctx,
                unit,
                &entry.outputs,
                &artifact_key,
            )
        {
            return refuse("library outputs could not be restored");
        }
        if !super::wrapper_outputs::restore(ctx.cas, &wrapper_outputs) {
            return refuse("wrapper outputs could not be restored");
        }
        let dest_bin = is_bin.then(|| {
            let profile_name = &crate::adapter::rust::profile::profile_dir(ctx.opt.release);
            super::dag_unit_publish::unit_dest_binary(unit, ctx, profile_name)
        });
        if !super::split_debuginfo::restore(
            ctx.cas,
            &debuginfo_outputs,
            &super::split_debuginfo::deps_dir(ctx.target_dir, ctx.opt.release),
            dest_bin.as_deref(),
            // `.dwo` files only come from unpacked DWARF, whose objects name this directory.
            Some(&super::split_dwarf_dir::unit_dir(
                &crate::core::cache_root::from_cas_root(ctx.cas.root()),
                action_key,
            )),
            &super::split_debuginfo::Placed::of(ctx),
        ) {
            return refuse("split debug info (.pdb/.dwp/.dSYM) could not be restored");
        }

        super::target_versions::note(ctx.target_dir, ctx.opt.release, &entry.outputs);
        super::target_versions::note(ctx.target_dir, ctx.opt.release, &debuginfo_outputs);
        // A hit is a use: keeps the objects at the young end of the cache's LRU order.
        for out in entry
            .outputs
            .iter()
            .chain(&wrapper_outputs)
            .chain(&debuginfo_outputs)
        {
            ctx.cas.touch_object(&out.cas_hash);
        }

        ctx.ac.note_found(&effective_key, action_key);
        if let Some(rk_map) = ctx.resolved_keys {
            let hashes: Vec<_> = entry
                .outputs
                .iter()
                .map(|o| (o, super::remote::bound_hash(ctx, unit, o)))
                .collect();
            let bound = super::dag_unit_publish::bind_interface_digest(
                &res_key,
                hashes
                    .iter()
                    .map(|(o, h)| (o.relative_path.as_path(), h.as_ref())),
            );
            rk_map.lock().unwrap().insert(unit.unit_id(), bound);
        }

        let effective_dirs: Option<BuildScriptDirectives> = if let Some(d) = current_directives {
            Some(d.clone())
        } else if meta_path.is_file() {
            fs::read_to_string(&meta_path)
                .ok()
                .and_then(|c| toml::from_str::<BuildScriptDirectives>(&c).ok())
        } else {
            None
        };
        if let Some(ref d) = effective_dirs {
            let dep_vars = d.dep_env_vars();
            if !dep_vars.is_empty() {
                let mut all_meta = ctx.dep_build_metadata.lock().unwrap();
                all_meta.insert(unit.unit_id(), dep_vars.clone());
                all_meta.insert(unit.package_name.clone(), dep_vars);
            }
            super::dag_unit_build_script::record_completed_directives(
                &unit.unit_id(),
                d,
                ctx.completed_cfgs,
                ctx.completed_env,
                ctx.completed_link_args,
            );
        }
        // A restored unit passes its dependencies' link-search directories on like a
        // compiled one does: a dependent compiled later in this build links against them.
        let empty_dirs = BuildScriptDirectives::default();
        let _ = super::dag_unit_build_script::inherit_dep_link_searches(
            unit,
            effective_dirs.as_ref().unwrap_or(&empty_dirs),
            ctx.completed_link_args,
        );

        for msg in [&entry.stdout, &entry.stderr] {
            super::unit_output::publish(ctx, unit, msg);
        }

        let kind = if is_bin {
            ActionKind::CompileBin
        } else {
            ActionKind::CompileRlib
        };
        let env = super::unit_env::compute_unit_rustc_env_with_target(
            unit,
            effective_dirs.as_ref(),
            None,
            Some(ctx.target_dir),
            ctx.opt.release,
        );
        let mut outputs: Vec<_> = entry
            .outputs
            .iter()
            .map(|o| ctx.target_dir.join(&o.relative_path))
            .collect();
        let module = module.filter(|_| unit.is_primary);
        if let Some(module) = &module {
            outputs.push(wasm::place(ctx, module)?);
        }
        ctx.recorded_actions.lock().unwrap().push(Action {
            id: entry.action_id.clone(),
            kind,
            description: format!("Restored {} from CAS", entry.action_id),
            toolchain: ctx.toolchain.clone(),
            inputs: Vec::new(),
            outputs,
            args: Vec::new(),
            env,
            dependencies: Vec::new(),
        });
        entry.outputs.extend(module);
        let made = super::cargo_json::Made {
            outputs: &entry.outputs,
            artifact_key: &artifact_key,
            fresh: true,
        };
        super::cargo_json::report(ctx, unit, effective_dirs.as_ref(), &made);
        if let Some(ref cb) = ctx.opt.progress {
            cb.0(BuildProgressEvent::UnitFinished);
        }
        if let Some(c) = ctx.cached_actions {
            c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        crate::core::unit_timings::note_restored();
        if crate::core::verbosity::level() >= 1 {
            eprintln!(
                "       Fresh {} v{} ({}, restored from the cache)",
                unit.package_name, unit.version, unit.kind
            );
        }
        return Ok(true);
    }
    refuse("entry outputs missing from the store, or no linkable library")
}

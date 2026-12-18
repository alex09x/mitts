/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The standard library planned into a build (see the parent module).

use super::{default_features, library_dir, std_crates, BuildStd, PLANNING_STD};
use crate::adapter::rust::types::{
    BuildMode, EffectivePlanExplanation, PlannedCompilationUnit, RustBuildOptions,
};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Whether `target` may have a standard library (`metadata.std` of its target spec), as
/// Cargo's `maybe_support_std`: unknown counts as yes.
fn target_supports_std(target: &str) -> bool {
    let rustc = crate::adapter::rust::compiler_resolve::resolve_rustc();
    let Ok(out) = std::process::Command::new(&rustc)
        .args([
            "--print=target-spec-json",
            "-Zunstable-options",
            "--target",
            target,
        ])
        .env("RUSTC_BOOTSTRAP", "1")
        .output()
    else {
        return true;
    };
    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .ok()
        .and_then(|v| v.get("metadata")?.get("std")?.as_bool())
        .unwrap_or(true)
}

/// A library-like unit: what a `-Z build-std` crate contributes as a root.
fn is_lib(unit: &PlannedCompilationUnit) -> bool {
    !unit.for_host
        && unit
            .kind
            .split(',')
            .any(|k| matches!(k, "lib" | "rlib" | "dylib"))
}

/// Plans the standard library for `opt`'s target and adds it to `plan` (see the module).
pub fn extend(
    plan: &mut EffectivePlanExplanation,
    opt: &RustBuildOptions,
    request: &BuildStd,
) -> Result<()> {
    // Without `--target` the library is built for the host into the same `target/<profile>`
    // as the project's crates, as Cargo does.
    let explicit = crate::adapter::rust::key_flags::resolve_explicit_target(opt);
    let target = explicit.clone().unwrap_or_else(|| {
        crate::adapter::rust::compiler_resolve::resolve_host_triple().to_string()
    });
    let harness = plan
        .units
        .iter()
        .any(|u| matches!(u.kind.as_str(), "test" | "bench"));
    let default = if target_supports_std(&target) {
        "std"
    } else {
        "core"
    };
    let crates = std_crates(&request.crates, default, harness);
    let library = library_dir()?;
    let mut packages: Vec<String> = crates.iter().cloned().collect();
    packages.push("sysroot".to_string());
    let std_opt = RustBuildOptions {
        manifest_path: Some(library.join("Cargo.toml")),
        package: None,
        packages,
        features: request.features.clone().unwrap_or_else(default_features),
        no_default_features: true,
        all_features: false,
        target_triple: explicit,
        // The project's own `--target-dir` (the plan's directory already names the triple).
        target_dir: opt.target_dir.clone(),
        // The library's lock is part of the toolchain: never rewritten.
        locked: true,
        // The standard library is always compiled to code, even for `check` (Cargo).
        mode: BuildMode::Build,
        start_dir: plan.manifest_path.parent().map(PathBuf::from),
        exclude: Vec::new(),
        test_targets: Vec::new(),
        all_tests: false,
        all_benches: false,
        bench_targets: Vec::new(),
        all_examples: false,
        example_targets: Vec::new(),
        bin_targets: Vec::new(),
        all_bins: false,
        lib_only: true,
        doc_only: false,
        test_all_examples: false,
        package_versions: Vec::new(),
        ..opt.clone()
    };
    PLANNING_STD.with(|p| p.set(true));
    let planned = crate::adapter::rust::planner::explain_plan(&std_opt);
    PLANNING_STD.with(|p| p.set(false));
    let std_plan = planned.context("planning the standard library for -Z build-std")?;

    // The crates asked for, then everything they need, nothing else (`sysroot` and `test`
    // only join the resolution).
    let by_id: HashMap<String, &PlannedCompilationUnit> =
        std_plan.units.iter().map(|u| (u.unit_id(), u)).collect();
    let roots: Vec<String> = std_plan
        .units
        .iter()
        .filter(|u| is_lib(u) && crates.contains(&u.package_name))
        .map(PlannedCompilationUnit::unit_id)
        .collect();
    for name in &crates {
        if !std_plan
            .units
            .iter()
            .any(|u| is_lib(u) && &u.package_name == name)
        {
            bail!("-Z build-std: the standard library has no crate named `{name}`");
        }
    }
    let mut keep: HashSet<String> = HashSet::new();
    let mut stack = roots.clone();
    while let Some(id) = stack.pop() {
        if keep.insert(id.clone()) {
            if let Some(u) = by_id.get(&id) {
                stack.extend(u.dependencies.iter().cloned());
            }
        }
    }

    let ws_root = plan
        .units
        .iter()
        .find_map(|u| u.workspace_root.clone())
        .or_else(|| plan.manifest_path.parent().map(PathBuf::from));
    let renamed: HashMap<String, String> = std_plan
        .units
        .iter()
        .filter(|u| keep.contains(&u.unit_id()))
        .map(|u| {
            let mut marked = u.clone();
            marked.is_std = true;
            (u.unit_id(), marked.unit_id())
        })
        .collect();
    let mut std_units: Vec<PlannedCompilationUnit> = Vec::new();
    for unit in std_plan.units.into_iter() {
        if !keep.contains(&unit.unit_id()) {
            continue;
        }
        let mut unit = unit;
        unit.is_std = true;
        unit.is_workspace = false;
        unit.is_primary = false;
        // The project's profile applies, not the library workspace's (Cargo).
        unit.workspace_root = ws_root.clone();
        unit.dependencies = unit
            .dependencies
            .iter()
            .map(|d| renamed.get(d).cloned().unwrap_or_else(|| d.clone()))
            .collect();
        std_units.push(unit);
    }
    let root_ids: Vec<String> = roots
        .iter()
        .filter_map(|id| renamed.get(id).cloned())
        .collect();

    // Every unit compiled for the target depends on the roots (Cargo's `attach_std_deps`).
    for unit in plan.units.iter_mut() {
        if unit.for_host || matches!(unit.kind.as_str(), "proc-macro" | "custom-build") {
            continue;
        }
        for id in &root_ids {
            if !unit.dependencies.contains(id) {
                unit.dependencies.push(id.clone());
            }
        }
    }
    plan.units.extend(std_units);
    Ok(())
}

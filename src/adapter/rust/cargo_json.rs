/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo's JSON messages about what a build made: a `compiler-artifact` for every unit and a
//! `build-script-executed` for every build script (`--message-format json`, #403). Tools take
//! the paths of programs and libraries from them: cargo-nextest its test executables (#344),
//! rust-analyzer the proc macros and each `OUT_DIR`.

pub mod package_id;
pub mod target;

use super::artifact_kind::{classify, library_file_name, ArtifactKind};
use super::build_script_directives::BuildScriptDirectives;
use super::dag_cache::ExecutionContext;
use super::profile::DebugInfo;
use super::types::{BuildProgressEvent, PlannedCompilationUnit};
use crate::adapter::BuildMode;
use crate::core::action_cache::CachedOutput;
use serde_json::{json, Value};
use std::path::PathBuf;

/// The outputs of a unit, compiled now or taken from the cache (`fresh`).
pub(super) struct Made<'a> {
    pub outputs: &'a [CachedOutput],
    /// As in the names of the libraries in the store.
    pub artifact_key: &'a str,
    pub fresh: bool,
}

/// Reports `unit` when messages were asked for: its build script, once for the package, and
/// its files.
pub(super) fn report(
    ctx: &ExecutionContext,
    unit: &PlannedCompilationUnit,
    directives: Option<&BuildScriptDirectives>,
    made: &Made,
) {
    let Some(progress) = ctx
        .opt
        .progress
        .as_ref()
        .filter(|_| ctx.opt.json_diagnostics)
    else {
        return;
    };
    let ran = directives.filter(|d| d.out_dir.is_some() || d.overridden);
    if let Some(record) = ran.map(|directives| build_script(unit, directives)) {
        if super::diagnostic_dedupe::first_time(&record) {
            progress.0(BuildProgressEvent::CompilerMessage(record));
        }
    }
    let record = artifact(ctx, unit, made);
    progress.0(BuildProgressEvent::CompilerMessage(record));
}

/// `package_id` of the unit in messages and in `mitts metadata`.
pub(crate) fn package_of(unit: &PlannedCompilationUnit) -> String {
    package_id::of(
        &unit.package_id,
        &unit.package_name,
        &unit.version,
        &unit.manifest_path,
    )
}

// The records are written by hand so that `reason` comes first, in Cargo's key order.

fn build_script(unit: &PlannedCompilationUnit, ran: &BuildScriptDirectives) -> String {
    let mut env: Vec<(&String, &String)> = ran.envs.iter().collect();
    env.sort();
    // The kind is kept only when it is not `native`.
    let paths: Vec<String> = ran
        .link_searches
        .iter()
        .map(|path| match path.split_once('=') {
            Some(("dependency" | "crate" | "framework" | "all" | "native", _)) => path.clone(),
            _ => format!("native={path}"),
        })
        .collect();
    format!(
        "{{\"reason\":\"build-script-executed\",\"package_id\":{},\"linked_libs\":{},\"linked_paths\":{},\"cfgs\":{},\"env\":{},\"out_dir\":{}}}",
        json!(package_of(unit)),
        json!(ran.link_libs),
        json!(paths),
        json!(ran.cfgs),
        json!(env),
        json!(ran.out_dir),
    )
}

fn artifact(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, made: &Made) -> String {
    let files: Vec<PathBuf> = made
        .outputs
        .iter()
        .filter_map(|output| file(ctx, unit, output, made))
        .map(|path| std::path::absolute(&path).unwrap_or(path))
        .collect();
    let is_program = made.outputs.iter().any(|output| output.executable);
    let executable = files.first().filter(|_| is_program);
    let fresh = made.fresh;
    let mut features = unit.features.clone();
    features.sort();
    format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":{},\"manifest_path\":{},\"target\":{},\"profile\":{},\"features\":{},\"filenames\":{},\"executable\":{},\"fresh\":{fresh}}}",
        json!(package_of(unit)),
        json!(unit.manifest_path),
        target::of_unit(unit),
        profile(ctx, unit),
        json!(features),
        json!(files),
        json!(executable),
    )
}

fn is_test(unit: &PlannedCompilationUnit) -> bool {
    matches!(unit.kind.as_str(), "test" | "custom-test")
}

fn profile(ctx: &ExecutionContext, unit: &PlannedCompilationUnit) -> Value {
    let settings = super::profile::resolve_unit_profile_for(
        &unit.manifest_path,
        &unit.package_name,
        unit.is_workspace,
        unit.for_host,
        ctx.opt.release,
        ctx.opt.mode == BuildMode::Test,
        unit.workspace_root.as_deref(),
    );
    let Ok(settings) = settings else {
        return Value::Null;
    };
    json!({
        "opt_level": settings.opt_level,
        "debuginfo": match settings.debuginfo {
            DebugInfo::None => json!(0),
            DebugInfo::LineDirectivesOnly => json!("line-directives-only"),
            DebugInfo::LineTablesOnly => json!("line-tables-only"),
            DebugInfo::Limited => json!(1),
            DebugInfo::Full => json!(2),
        },
        "debug_assertions": settings.debug_assertions,
        "overflow_checks": settings.overflow_checks,
        "test": is_test(unit),
    })
}

/// Where `output` of the unit is once the command has ended: in the target directory, or in the
/// store when it is a dependency's. The WebAssembly module of a dependency is at neither place.
fn file(
    ctx: &ExecutionContext,
    unit: &PlannedCompilationUnit,
    output: &CachedOutput,
    made: &Made,
) -> Option<PathBuf> {
    let name = &output.relative_path;
    if name.components().count() > 1 {
        return Some(ctx.target_dir.join(name)).filter(|path| path.is_file());
    }
    let kind = classify(name)?;
    let extension = name.extension()?.to_str()?;
    let profile = ctx
        .target_dir
        .join(super::profile::profile_dir(ctx.opt.release));
    let crate_name = unit.target_name.replace('-', "_");
    let uplifted = profile.join(library_file_name(&crate_name, extension));
    let is_uplifted = unit.is_primary && kind != ArtifactKind::Rmeta;
    let found = is_uplifted
        .then_some(uplifted)
        .into_iter()
        .chain([profile.join("deps").join(name), profile.join(name)])
        .find(|path| path.is_file());
    found.or_else(|| {
        let mut key = made.artifact_key.to_string();
        let mut kinds = made
            .outputs
            .iter()
            .filter_map(|o| classify(&o.relative_path));
        if kinds.all(|kind| kind == ArtifactKind::Rmeta) {
            key.push_str("-m");
        }
        ctx.cas
            .named_artifact_path_with_disambiguator(
                &unit.target_name,
                &output.cas_hash,
                &key,
                extension,
            )
            .ok()
    })
}

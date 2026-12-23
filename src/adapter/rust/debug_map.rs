/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a debugger and a backtrace need of a program built on macOS (#415).
//!
//! Apple's linker does not copy debug info into the program. It writes a map with the path of
//! each object file the code comes from, and whoever wants a line number opens that file.
//!
//! So the files have to stay where they were linked. Mitts compiles in a staging directory that
//! is emptied once the outputs are stored. For a unit of the project that leaves objects it is
//! `<target>/<profile>/.mitts-objects/<crate>-<id>`, and the objects stay in it until the unit
//! has been compiled again ([`objects`]). They are in no store: rustc links them from its
//! incremental session, where copying them took a build of 100 test executables, 6000 objects,
//! longer than linking. An executable is good only together with its own objects, and is not
//! restored without them.
//!
//! The linker also leaves out every object whose debug info names no directory. Elsewhere the
//! path of the project is removed from what is compiled; here it becomes `.`.
//!
//! None of this applies when the project's crates go to the shared cache
//! (`MITTS_SHARE_WORKSPACE_CRATES=1`): an executable that names its own checkout could not be
//! used by another.

use super::compiler_args::{crate_types, incremental};
use super::dag_cache::ExecutionContext;
use super::types::{BuildMode, PlannedCompilationUnit, RustBuildOptions};
use std::path::{Path, PathBuf};

pub(crate) mod objects;

/// The part of a unit's key that says what [`of`] answers.
const FLAG: &str = "DEBUG_MAP=";
/// Root of the project in debug info.
pub(crate) const ROOT: &str = ".";

/// How the code of a unit is found from a program.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DebugMap {
    /// As on any other system.
    None,
    /// The objects name [`ROOT`]; they end up in an archive, or in a `.dSYM` bundle.
    Named,
    /// They name it and stay in this directory, or in another of its [`objects::places`].
    Kept(PathBuf),
}

/// The part of the key for `unit`, built for `triple` with `split-debuginfo` set to `split`
/// (`None` without debug info).
pub(crate) fn key_flag(
    unit: &PlannedCompilationUnit,
    opt: &RustBuildOptions,
    target_dir: &Path,
    triple: &str,
    split: Option<&str>,
) -> Option<String> {
    let is_checked = matches!(opt.mode, BuildMode::Check | BuildMode::Clippy) && !unit.for_host;
    if !cfg!(target_os = "macos")
        || !triple.contains("-apple-")
        || is_checked
        || super::member_store::is_shared(opt)
        || !super::unit_inputs::is_mutable_unit(unit)
    {
        return None;
    }
    if split? != "unpacked" || !leaves_objects(unit) {
        return Some(format!("{FLAG}{ROOT}"));
    }
    let profile_dir = target_dir.join(super::profile::profile_dir(opt.release));
    let profile_dir = std::path::absolute(&profile_dir).unwrap_or(profile_dir);
    let id = incremental::staging_id(target_dir, unit, opt.release, opt.mode);
    let crate_name = super::crate_names::crate_name(unit);
    let dir = profile_dir
        .join(objects::DIR)
        .join(format!("{crate_name}-{id}"));
    Some(format!("{FLAG}{}", dir.display()))
}

/// Whether rustc links the unit, and so leaves its objects: an archive has them inside.
fn leaves_objects(unit: &PlannedCompilationUnit) -> bool {
    let linked = |kind: &str| matches!(kind, "dylib" | "cdylib" | "proc-macro");
    if !unit.library_example.is_empty() {
        return crate_types::of(unit).into_iter().any(linked);
    }
    unit.kind.split(',').map(str::trim).any(|kind| {
        linked(kind) || matches!(kind, "bin" | "test" | "custom-test" | "example" | "bench")
    })
}

/// What the key of `unit` says.
pub(crate) fn of(ctx: &ExecutionContext<'_>, unit: &PlannedCompilationUnit) -> DebugMap {
    let flags = ctx.unit_flags.and_then(|flags| flags.get(&unit.unit_id()));
    let mut flags = flags.into_iter().flatten();
    match flags.find_map(|flag| flag.strip_prefix(FLAG)) {
        None => DebugMap::None,
        Some(ROOT) => DebugMap::Named,
        Some(dir) => DebugMap::Kept(dir.into()),
    }
}

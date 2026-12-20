// Mitts Build — what the dependents of a proc macro are keyed by
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{dag_cache::ExecutionContext, types::PlannedCompilationUnit};
use super::{metadata_section::rustc_section, portable_dwarf};
use crate::core::{action_cache::CachedOutput, hash::Sha256};
use std::borrow::Cow;

/// The hash a dependent binds for one output of `unit` (see `bind_interface_digest`).
///
/// A proc macro has no `.rmeta`, so its dependents bind its bytes, and those name the
/// machine: with unpacked DWARF its own `.dwo` directory and that of the host libraries it
/// links (the linker orders its strings by them), on Windows its PDB. While S3 is on, a proc
/// macro of an immutable package binds its `.rustc` section instead: the crate metadata with
/// the SVH that rustc checks in dependents, like a library's `.rmeta`.
pub(in crate::adapter::rust) fn bound_hash<'a>(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    out: &'a CachedOutput,
) -> Cow<'a, str> {
    if unit.kind != "proc-macro" || !portable_dwarf(unit) {
        return Cow::Borrowed(&out.cas_hash);
    }
    match rustc_section(&ctx.cas.object_path(&out.cas_hash)) {
        Some(metadata) => Cow::Owned(format!("rustc:{}", Sha256::digest(&metadata))),
        None => Cow::Borrowed(&out.cas_hash),
    }
}

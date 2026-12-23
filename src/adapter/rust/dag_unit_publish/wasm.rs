// Mitts Build — publish WebAssembly cdylibs and restore them from the local store
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{
    dag_cache::ExecutionContext, key_flags, profile, types::PlannedCompilationUnit,
};
use super::CachedOutput;
use crate::adapter::BuildMode;
use anyhow::{ensure, Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) fn is_module(output: &CachedOutput) -> bool {
    output
        .relative_path
        .extension()
        .is_some_and(|ext| ext == "wasm")
}

/// A cdylib is a final module, not a Rust --extern library. rustc gives it
/// neither a lib prefix nor an extra-filename suffix.
pub(crate) fn required(unit: &PlannedCompilationUnit, ctx: &ExecutionContext) -> Option<PathBuf> {
    if unit.for_host
        || matches!(ctx.opt.mode, BuildMode::Check | BuildMode::Clippy)
        || !unit.kind.split(',').any(|kind| kind.trim() == "cdylib")
    {
        return None;
    }
    let triple = key_flags::resolve_effective_target_triple(ctx.opt, ctx.toolchain);
    if !matches!(triple.split('-').next(), Some("wasm32" | "wasm64")) {
        return None;
    }
    let name = unit.target_name.replace('-', "_");
    Some(PathBuf::from(profile::profile_dir(ctx.opt.release)).join(format!("{name}.wasm")))
}

/// The version after the magic number is not the same for a module and for the component that
/// `wasm32-wasip2` makes of it.
fn check_module(path: &Path) -> Result<()> {
    let mut header = [0; 8];
    std::fs::File::open(path)?.read_exact(&mut header)?;
    ensure!(header.starts_with(b"\0asm"), "invalid WebAssembly header");
    Ok(())
}

pub(crate) fn place(ctx: &ExecutionContext, output: &CachedOutput) -> Result<PathBuf> {
    let rel = &output.relative_path;
    let dest = ctx.target_dir.join(rel);
    crate::core::target_index::check_or_restore(
        ctx.target_index,
        ctx.cas,
        &output.cas_hash,
        &dest,
        &rel.to_string_lossy(),
        false,
    )
    .with_context(|| {
        format!(
            "Cannot publish required WebAssembly module {}",
            dest.display()
        )
    })?;
    check_module(&dest)
        .with_context(|| format!("Invalid WebAssembly output {}", dest.display()))?;
    Ok(dest)
}

pub(super) fn publish(
    ctx: &ExecutionContext,
    staging: &Path,
    relative_path: PathBuf,
) -> Result<(CachedOutput, PathBuf)> {
    let source = staging.join(relative_path.file_name().expect("module file name"));
    check_module(&source)
        .with_context(|| format!("Missing or invalid WebAssembly cdylib {}", source.display()))?;
    let (cas_hash, file_size) = ctx.cas.store_file(&source)?;
    let output = CachedOutput {
        relative_path,
        cas_hash,
        file_size,
        executable: false,
    };
    Ok((output, source))
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Examples that are libraries: `[[example]]` with `crate-type = ["cdylib"]` (#401).
//!
//! Crates for writing loadable modules (of SQLite, Redis, nginx) have such examples. They were
//! compiled as programs, and without a `main` neither the examples nor `mitts test` built.
//! Cargo puts the libraries into `<profile>/examples` under their plain names. Nothing links
//! against them, so they take no part in the dependencies of a build.

use super::artifact_kind::library_file_name;
use super::dag_cache::ExecutionContext;
use super::types::PlannedCompilationUnit;
use crate::core::action_cache::CachedOutput;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The directory of a profile that examples are placed in.
const DIR: &str = "examples";

/// What rustc calls the library of a `crate_type` for `triple`; `None` for a program.
fn file_name(crate_type: &str, crate_name: &str, triple: &str) -> Option<String> {
    let windows = triple.contains("-windows");
    let extension = match crate_type {
        "lib" | "rlib" => "rlib",
        "cdylib" if triple.starts_with("wasm") => return Some(format!("{crate_name}.wasm")),
        "cdylib" | "dylib" | "proc-macro" if windows => "dll",
        "cdylib" | "dylib" | "proc-macro" if triple.contains("-apple-") => "dylib",
        "cdylib" | "dylib" | "proc-macro" => "so",
        "staticlib" if windows && triple.ends_with("-msvc") => "lib",
        "staticlib" => "a",
        _ => return None,
    };
    Some(library_file_name(crate_name, extension))
}

/// The files of the example, below the profile directory; none for any other unit.
pub fn files(unit: &PlannedCompilationUnit, triple: &str) -> Vec<PathBuf> {
    let crate_name = unit.target_name.replace('-', "_");
    let mut files: Vec<PathBuf> = unit
        .library_example
        .iter()
        .filter_map(|crate_type| file_name(crate_type, &crate_name, triple))
        .map(|name| Path::new(DIR).join(name))
        .collect();
    files.dedup();
    files
}

/// Stores what rustc left in `staging` and places it. The outputs, where they are now, and
/// the staged files.
pub(crate) fn publish(
    ctx: &ExecutionContext,
    unit: &PlannedCompilationUnit,
    staging: &Path,
) -> Result<(Vec<CachedOutput>, Vec<PathBuf>, Vec<PathBuf>)> {
    let triple = if unit.for_host {
        super::compiler_resolve::resolve_host_triple().to_string()
    } else {
        super::key_flags::resolve_effective_target_triple(ctx.opt, ctx.toolchain)
    };
    let profile = PathBuf::from(super::profile::profile_dir(ctx.opt.release));
    let (mut outputs, mut placed, mut staged) = (Vec::new(), Vec::new(), Vec::new());
    for file in files(unit, &triple) {
        let source = staging.join(file.file_name().unwrap_or_default());
        let (cas_hash, file_size) = ctx
            .cas
            .store_file(&source)
            .with_context(|| format!("rustc left no {}", source.display()))?;
        let output = CachedOutput {
            relative_path: profile.join(file),
            cas_hash,
            file_size,
            executable: false,
        };
        placed.push(place(ctx, &output)?);
        outputs.push(output);
        staged.push(source);
    }
    Ok((outputs, placed, staged))
}

/// Whether `output` is a library of an example; a check leaves only metadata, which is not
/// placed.
pub(crate) fn is_file(output: &CachedOutput) -> bool {
    output
        .relative_path
        .parent()
        .is_some_and(|dir| dir.ends_with(DIR))
}

/// Puts a stored library where it belongs in the target directory.
pub(crate) fn place(ctx: &ExecutionContext, output: &CachedOutput) -> Result<PathBuf> {
    let dest = ctx.target_dir.join(&output.relative_path);
    crate::core::target_index::check_or_restore(
        ctx.target_index,
        ctx.cas,
        &output.cas_hash,
        &dest,
        &output.relative_path.to_string_lossy(),
        false,
    )
    .with_context(|| format!("cannot place the example {}", dest.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named_as_rustc_names_them() {
        let unit = PlannedCompilationUnit {
            target_name: "my-plug".into(),
            kind: "example".into(),
            library_example: ["cdylib", "staticlib", "lib", "rlib"]
                .map(str::to_string)
                .to_vec(),
            ..Default::default()
        };
        for (triple, expected) in [
            (
                "x86_64-unknown-linux-gnu",
                ["libmy_plug.so", "libmy_plug.a"],
            ),
            ("aarch64-apple-darwin", ["libmy_plug.dylib", "libmy_plug.a"]),
            ("x86_64-pc-windows-msvc", ["my_plug.dll", "my_plug.lib"]),
            ("x86_64-pc-windows-gnu", ["my_plug.dll", "libmy_plug.a"]),
            ("wasm32-unknown-unknown", ["my_plug.wasm", "libmy_plug.a"]),
        ] {
            let expected: Vec<PathBuf> = expected
                .iter()
                .chain(&["libmy_plug.rlib"])
                .map(|name| Path::new("examples").join(name))
                .collect();
            assert_eq!(files(&unit, triple), expected, "{triple}");
        }
        assert!(files(&PlannedCompilationUnit::default(), "x86_64-apple-darwin").is_empty());
    }
}

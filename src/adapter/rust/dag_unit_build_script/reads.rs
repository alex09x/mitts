/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a crate is made from beside its sources and what its build script prints and leaves in
//! `OUT_DIR`: native libraries, and the files watched by a script that does nothing else.

use crate::adapter::rust::build_script_directives::BuildScriptDirectives;
use crate::adapter::rust::types::PlannedCompilationUnit;
use crate::adapter::rust::unit_inputs::is_mutable_unit;
use crate::core::hash::{bytes_to_hex, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// The part of `unit`'s key that comes from its build script, beside the contents of `OUT_DIR`:
/// what it prints, and what is in the files that says nothing of. `natives` are the libraries.
pub(crate) fn compile_hash(
    unit: &PlannedCompilationUnit,
    directives: &BuildScriptDirectives,
    natives: &[(String, String)],
) -> String {
    let printed = directives.compute_compile_hash();
    let mut read: Vec<(String, String)> = watched(unit, directives).into_iter().collect();
    read.extend_from_slice(natives);
    match read.is_empty() {
        true => printed,
        false => digest(&printed, &read),
    }
}

/// The key of a unit without a build script.
pub(crate) fn key_without_script(action_key: &str, natives: &[(String, String)]) -> String {
    match natives.is_empty() {
        true => action_key.to_string(),
        false => format!("{action_key}:native:{}", digest("", natives)),
    }
}

fn digest(printed: &str, read: &[(String, String)]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"script_reads_v1:");
    hasher.update(printed.as_bytes());
    for (name, digest) in read {
        for part in ["\n", name, "=", digest] {
            hasher.update(part.as_bytes());
        }
    }
    bytes_to_hex(&hasher.finalize())
}

/// The files watched by a script that does nothing else, without the script itself.
///
/// `sqlx migrate build-script` writes such a one: a macro reads the migrations, cannot tell rustc
/// so, and the script is there to have the crate compiled again. What any other script makes of
/// the files is in its output, and there are scripts that watch every file of a repository. The
/// files of a published package do not change.
fn watched(
    unit: &PlannedCompilationUnit,
    directives: &BuildScriptDirectives,
) -> BTreeMap<String, String> {
    if !directives.only_watches() || !is_mutable_unit(unit) {
        return BTreeMap::new();
    }
    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
    let ws_root = std::cell::LazyCell::new(|| {
        crate::adapter::rust::compiler::find_workspace_root(&unit.manifest_path)
    });
    let files = directives.rerun_if_changed_hashes.iter();
    files
        .filter_map(|(file, digest)| {
            let path = pkg_dir.join(file);
            let in_package = path.strip_prefix(pkg_dir).unwrap_or(&path);
            let script = &directives.script_inputs;
            if script.contains_key(in_package.to_string_lossy().as_ref()) {
                return None;
            }
            let out_dir = directives.out_dir.as_deref().unwrap_or(pkg_dir);
            let name = if let Ok(inside) = path.strip_prefix(pkg_dir) {
                inside.display().to_string()
            } else if let Ok(inside) = path.strip_prefix(out_dir) {
                format!("<OUT_DIR>/{}", inside.display())
            } else if let Ok(inside) = path.strip_prefix(&*ws_root) {
                format!("<workspace>/{}", inside.display())
            } else {
                file.clone()
            };
            let name = crate::adapter::rust::inputs::portable_label(name);
            Some((name, digest.clone()))
        })
        .collect()
}

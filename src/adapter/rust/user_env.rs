/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Variables of the user that a registry crate reads with `env!` or `option_env!` (issue 436),
//! as `const-random-macro` does with `CONST_RANDOM_SEED`.
//!
//! The sources of such a crate are not looked at in a build: its checksum stands for them, and its
//! key says nothing about variables. The `env!` may also come from a macro of another crate or
//! from a file that a script has written. Only rustc knows, and says it when it has compiled the
//! crate. A result for which nothing was read is stored under the key itself. For another one the
//! variables are written down as its inputs (`ActionManifest`), like the files that a crate of the
//! project includes, and it is found again only with the same values.

use super::build_script_directives::BuildScriptDirectives;
use super::types::PlannedCompilationUnit;
use crate::core::build_env::{recorded, PACKAGE_VARS};
use anyhow::Result;
use std::fs;
use std::path::Path;

/// In the key of every registry crate: before 0.6.11 nobody wrote down what a crate had read, so
/// what was stored then is of no use.
const KEY_FLAG: &str = "USER_ENV_INPUTS=1";

pub(crate) fn key_flag(unit: &PlannedCompilationUnit) -> Option<String> {
    let is_registry = !super::unit_inputs::is_mutable_unit(unit);
    is_registry.then(|| KEY_FLAG.to_string())
}

/// Whether every crate that reads the variable gets it from Mitts. The key has what it is taken
/// from. A crate without a build script gets `OUT_DIR` as it is, as with Cargo.
fn is_set(name: &str, has_script: bool) -> bool {
    let names = [
        "CARGO_CRATE_NAME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
    ];
    match name {
        "OUT_DIR" => has_script,
        name => names.contains(&name) || PACKAGE_VARS.contains(&name),
    }
}

/// The variables that rustc read for a registry crate, compiled in `staging`, as inputs of its
/// result.
pub(crate) fn inputs(
    staging: &Path,
    directives: Option<&BuildScriptDirectives>,
) -> Result<Vec<(String, String)>> {
    let has_script = directives.is_some_and(|directives| directives.out_dir.is_some());
    let mut inputs = Vec::new();
    let mut is_told = false;
    for entry in fs::read_dir(staging)? {
        let path = entry?.path();
        let is_dep_info = path.extension().is_some_and(|extension| extension == "d");
        if !is_dep_info || super::unit_inputs::is_build_script_dep_info(&path, has_script) {
            continue;
        }
        is_told = true;
        for (name, value) in super::dep_info::parse_dep_info_full(&path, None)?.env_deps {
            let is_known =
                directives.is_some_and(|directives| is_of_script(&name, &value, directives));
            if !is_set(&name, has_script) && !is_known {
                inputs.push((format!("env:{name}"), recorded(value.as_deref())));
            }
        }
    }
    if !is_told {
        anyhow::bail!("No .d dep-info found in {staging:?}");
    }
    inputs.sort();
    inputs.dedup();
    Ok(inputs)
}

/// Whether the build script has set the variable to `value`: what it said is in the key. But of a
/// path in `OUT_DIR` the key does not say where that is.
fn is_of_script(name: &str, value: &Option<String>, directives: &BuildScriptDirectives) -> bool {
    let is_path = |value: &String| {
        let out_dir = directives.out_dir.as_ref();
        out_dir.is_some_and(|out| value.contains(&*out.to_string_lossy()))
    };
    let set = directives.envs.get(name).filter(|value| !is_path(value));
    set.is_some() && set == value.as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_always_set_is_set() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("Cargo.toml");
        fs::write(&manifest_path, "[package]\nname = \"a\"\n").unwrap();
        let unit = PlannedCompilationUnit {
            manifest_path,
            ..Default::default()
        };
        let env = crate::adapter::rust::unit_env::compute_unit_rustc_env(&unit, None, None);
        for name in PACKAGE_VARS {
            assert!(is_set(name, false) && env.contains_key(name), "{name}");
        }
        let is_known = |name: &&String| !name.starts_with("CARGO_PKG_") || is_set(name, false);
        assert!(env.keys().all(|name| is_known(&name)));
    }

    #[test]
    fn what_the_script_has_set_is_in_the_key() {
        let lines = "cargo:rustc-env=A=one\ncargo:rustc-env=B=/out/b.rs";
        let mut directives = BuildScriptDirectives::parse_stdout(lines);
        directives.out_dir = Some("/out".into());
        let is_known = |name: &str, value: Option<&str>| {
            is_of_script(name, &value.map(str::to_string), &directives)
        };
        assert!(is_known("A", Some("one")));
        // A wrapper of rustc gave it another value, or it is where the output lies.
        assert!(!is_known("A", Some("two")) && !is_known("B", Some("/out/b.rs")));
        assert!(!is_known("C", None) && !is_known("C", Some("one")));
    }
}

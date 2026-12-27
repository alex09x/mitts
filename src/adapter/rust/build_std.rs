/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `-Z build-std`: the standard library built from the toolchain's `rust-src` as part of
//! the build, as Cargo does it (`cargo/src/compiler/standard_lib.rs`, #325).
//!
//! The workspace at `<sysroot>/lib/rustlib/src/rust/library` is planned like any other,
//! with its own `Cargo.lock`, for the build's target: the crates `-Z build-std` names
//! (`std` by default, which adds `core`, `alloc`, `proc_macro`, `panic_unwind` and
//! `compiler_builtins`) with the features `-Z build-std-features` names (`panic-unwind`,
//! `backtrace` and `default` by default). Its units join the plan marked `is_std`: they
//! are built with the project's profile, `-Z force-unstable-if-unmarked` and
//! `RUSTC_BOOTSTRAP=1`, as non-local packages, and every unit built for the target
//! (not host tools, build scripts or proc macros) depends on the roots and reaches them
//! through `--extern noprelude:<crate>`.

mod plan;
pub use plan::extend;

use anyhow::{bail, Context, Result};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

/// What `-Z build-std[=crates]` and `-Z build-std-features[=features]` asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildStd {
    /// Crates named by `-Z build-std=…`; empty for plain `-Z build-std`.
    pub crates: Vec<String>,
    /// `-Z build-std-features=…`; `None` keeps Cargo's default.
    pub features: Option<Vec<String>>,
}

static REQUESTED: OnceLock<Option<BuildStd>> = OnceLock::new();

thread_local! {
    /// Set while the standard library's own workspace is planned, so that plan does not
    /// try to build a standard library of its own.
    static PLANNING_STD: Cell<bool> = const { Cell::new(false) };
}

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Reads the `-Z` flags of the command line. `Ok(None)`: no build-std. `Err(flag)`: a flag
/// Mitts does not support.
pub fn parse(flags: &[String]) -> std::result::Result<Option<BuildStd>, String> {
    let mut build_std: Option<BuildStd> = None;
    let mut features: Option<Vec<String>> = None;
    for flag in flags {
        let (name, value) = match flag.split_once('=') {
            Some((n, v)) => (n.trim(), Some(v)),
            None => (flag.trim(), None),
        };
        match name.replace('_', "-").as_str() {
            // Cargo's gates for profile settings Mitts takes without them (issue 339).
            "unstable-options"
            | "panic-immediate-abort"
            | "codegen-backend"
            | "trim-paths"
            | "profile-rustflags" => {}
            "build-std" => {
                build_std = Some(BuildStd {
                    crates: value.map(list).unwrap_or_default(),
                    features: None,
                })
            }
            "build-std-features" => features = Some(value.map(list).unwrap_or_default()),
            _ => return Err(flag.clone()),
        }
    }
    if let Some(bs) = build_std.as_mut() {
        bs.features = features;
    }
    Ok(build_std)
}

/// Records the build-std request of this process (once, from the command line).
pub fn set(request: Option<BuildStd>) {
    let _ = REQUESTED.set(request);
}

/// Whether the toolchain in use takes unstable features (nightly or a local `-dev` build).
fn nightly() -> bool {
    super::compiler_resolve::active_toolchain()
        .map(|t| t.verbose_version.contains("-nightly") || t.verbose_version.contains("-dev"))
        .unwrap_or(false)
}

/// `-Z build-std` on the command line needs a nightly toolchain, as Cargo's `-Z` does.
pub fn require_nightly() -> Result<()> {
    if !nightly() {
        bail!("`-Z build-std` needs a nightly toolchain, as in Cargo (`+nightly` or `rustup override set nightly`)");
    }
    Ok(())
}

/// A list from configuration: an array, or a comma-separated string (the environment).
fn config_list(value: &super::cargo_config_value::ConfigValue) -> Result<Vec<String>> {
    match &value.value {
        toml::Value::String(s) => Ok(list(s)),
        _ => value.as_string_list(),
    }
}

/// `[unstable] build-std` / `build-std-features` from the Cargo configuration of `dir`
/// (or `CARGO_UNSTABLE_BUILD_STD[_FEATURES]`), as Cargo reads them; the command line wins.
/// Like Cargo, the `[unstable]` table only applies on a nightly toolchain.
pub fn from_config() -> Result<Option<BuildStd>> {
    let dir = &std::env::current_dir()?;
    let Some(crates) = super::cargo_config_value::get(dir, "unstable.build-std")? else {
        return Ok(None);
    };
    if !nightly() {
        eprintln!(
            "warning: `unstable.build-std` from {} is ignored: unstable features need a nightly toolchain",
            crates.origin
        );
        return Ok(None);
    }
    let features = super::cargo_config_value::get(dir, "unstable.build-std-features")?
        .map(|v| config_list(&v))
        .transpose()?;
    Ok(Some(BuildStd {
        crates: config_list(&crates)?,
        features,
    }))
}

/// The build-std request of this process, unless the standard library itself is planned.
pub fn requested() -> Option<&'static BuildStd> {
    if PLANNING_STD.with(Cell::get) {
        return None;
    }
    REQUESTED.get().and_then(Option::as_ref)
}

/// True while the `library` workspace is planned. Its own `[profile]` tables (with the
/// unstable `rustflags` key) are ignored, as Cargo ignores them: std uses the project's.
pub fn planning_std() -> bool {
    PLANNING_STD.with(Cell::get)
}

/// Cargo's `std_crates`: the named crates, or `default`; `std` adds the crates it needs,
/// `test` only when a unit is a test harness; `core` adds `compiler_builtins`.
pub fn std_crates(named: &[String], default: &str, harness: bool) -> BTreeSet<String> {
    let mut crates: BTreeSet<String> = named.iter().cloned().collect();
    if crates.is_empty() {
        crates.insert(default.to_string());
    }
    if crates.contains("std") {
        for c in [
            "core",
            "alloc",
            "proc_macro",
            "panic_unwind",
            "compiler_builtins",
        ] {
            crates.insert(c.to_string());
        }
        if harness {
            crates.insert("test".to_string());
        }
    } else if crates.contains("core") {
        crates.insert("compiler_builtins".to_string());
    }
    crates
}

/// Cargo's default `-Z build-std-features`.
fn default_features() -> Vec<String> {
    ["panic-unwind", "backtrace", "default"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

static LIBRARY: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Whether `dir` is a package of the toolchain's standard library sources. Those are part
/// of the toolchain, whose identity every key holds, so they count as immutable like a
/// registry package: the shared cache keeps the library for every project and worktree.
/// Only consulted while `-Z build-std` is in use.
pub fn is_library_package(dir: &std::path::Path) -> bool {
    if REQUESTED.get().and_then(Option::as_ref).is_none() {
        return false;
    }
    LIBRARY
        .get_or_init(|| library_dir().ok().and_then(|d| d.canonicalize().ok()))
        .as_ref()
        .is_some_and(|lib| {
            dir.canonicalize()
                .unwrap_or_else(|_| dir.to_path_buf())
                .starts_with(lib)
        })
}

/// `<sysroot>/lib/rustlib/src/rust/library`, which must hold a `Cargo.lock`.
fn library_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("__CARGO_TESTS_ONLY_SRC_ROOT") {
        return Ok(dir.into());
    }
    let rustc = super::compiler_resolve::resolve_rustc();
    let out = std::process::Command::new(&rustc)
        .args(["--print", "sysroot"])
        .output()
        .with_context(|| format!("running {} --print sysroot", rustc.display()))?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let dir = sysroot.join("lib/rustlib/src/rust/library");
    let lock = dir.join("Cargo.lock");
    if !lock.is_file() {
        let mut msg = format!(
            "{lock:?} does not exist, unable to build with the standard library, try:\n        rustup component add rust-src"
        );
        if let Ok(toolchain) = std::env::var("RUSTUP_TOOLCHAIN") {
            msg.push_str(&format!(" --toolchain {toolchain}"));
        }
        bail!(msg);
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn flags_parse_as_cargo_spells_them() {
        assert_eq!(parse(&s(&["unstable-options"])), Ok(None));
        assert_eq!(parse(&s(&["build-std"])), Ok(Some(BuildStd::default())));
        assert_eq!(
            parse(&s(&[
                "build-std=core,alloc",
                "build-std-features=compiler-builtins-mem"
            ])),
            Ok(Some(BuildStd {
                crates: s(&["core", "alloc"]),
                features: Some(s(&["compiler-builtins-mem"])),
            }))
        );
        assert_eq!(parse(&s(&["build_std"])), Ok(Some(BuildStd::default())));
        assert_eq!(parse(&s(&["sbom"])), Err("sbom".to_string()));
    }

    #[test]
    fn crates_follow_cargo() {
        let std = std_crates(&[], "std", false);
        assert_eq!(
            std.into_iter().collect::<Vec<_>>(),
            s(&[
                "alloc",
                "compiler_builtins",
                "core",
                "panic_unwind",
                "proc_macro",
                "std"
            ])
        );
        assert!(std_crates(&[], "std", true).contains("test"));
        assert_eq!(
            std_crates(&[], "core", true)
                .into_iter()
                .collect::<Vec<_>>(),
            s(&["compiler_builtins", "core"])
        );
        assert_eq!(
            std_crates(&s(&["alloc"]), "std", false)
                .into_iter()
                .collect::<Vec<_>>(),
            s(&["alloc"])
        );
    }
}

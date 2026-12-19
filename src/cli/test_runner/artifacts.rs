/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `compiler-artifact` records for the test executables of `mitts test --message-format json`.
//!
//! cargo-nextest runs `$CARGO test --no-run --message-format json-render-diagnostics` and
//! takes its test binaries from these records: the ones whose profile has `"test": true` and
//! an `executable`, matched to `cargo metadata` by `package_id` (#344). Mitts wrote only
//! `compiler-message` and `build-finished`, so nextest found no tests at all.

use crate::core::action::{ActionKind, BuildPlan};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The record for every test executable `plan` built, in Cargo's key order.
pub fn records(plan: &BuildPlan, root_dir: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for action in &plan.actions {
        if action.kind != ActionKind::CompileBin {
            continue;
        }
        let Some((internal_id, unit)) = action.id.split_once("::") else {
            continue;
        };
        let Some(target_name) = unit
            .strip_prefix("test:")
            .or_else(|| unit.strip_prefix("custom-test:"))
        else {
            continue;
        };
        let Some(executable) = action
            .outputs
            .iter()
            .find(|out| super::discover::is_executable_binary(out))
        else {
            continue;
        };
        let executable = absolute(root_dir, executable);
        let name = env(action, "CARGO_PKG_NAME");
        let version = env(action, "CARGO_PKG_VERSION");
        let manifest = action
            .env
            .get("CARGO_MANIFEST_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env(action, "CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        let package_id =
            crate::cli::metadata::cargo_package_id(internal_id, &name, &version, &manifest);
        lines.push(record(
            &package_id,
            &manifest,
            target(target_name, &name, &action.args, root_dir),
            profile(&action.args),
            features(&action.args),
            &executable,
        ));
    }
    lines
}

fn record(
    package_id: &str,
    manifest: &Path,
    target: Value,
    profile: Value,
    features: Vec<String>,
    executable: &Path,
) -> String {
    // By hand so `reason` comes first, as Cargo writes it.
    format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":{},\"manifest_path\":{},\"target\":{},\"profile\":{},\"features\":{},\"filenames\":{},\"executable\":{},\"fresh\":false}}",
        json!(package_id),
        json!(manifest),
        target,
        profile,
        json!(features),
        json!([executable]),
        json!(executable),
    )
}

fn env(action: &crate::core::action::Action, key: &str) -> String {
    action.env.get(key).cloned().unwrap_or_default()
}

fn absolute(root_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root_dir.join(path)
    }
}

/// The value after `flag` (`--edition 2021`) or after `-C key=` (`-C opt-level=3`).
fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().map(String::as_str);
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(value);
        }
    }
    None
}

fn codegen<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    let mut last = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let option = if arg == "-C" {
            iter.next().map(String::as_str)
        } else {
            arg.strip_prefix("-C")
        };
        if let Some(value) = option.and_then(|o| o.strip_prefix(&prefix)) {
            last = Some(value);
        }
    }
    last
}

/// Mitts names a package's test units after the target they test: `<lib>_unit_test` for the
/// library, `<bin>_bin_test` for a binary, the test's own name otherwise.
fn target(unit_name: &str, package: &str, args: &[String], root_dir: &Path) -> Value {
    let lib_name = package.replace('-', "_");
    let (kind, name) = if unit_name == format!("{lib_name}_unit_test") {
        ("lib", lib_name)
    } else if let Some(bin) = unit_name.strip_suffix("_bin_test") {
        ("bin", bin.to_string())
    } else {
        ("test", unit_name.to_string())
    };
    // A member's crate root is relative to the workspace root, as rustc got it (#348);
    // Cargo reports it absolute.
    let src_path = args
        .iter()
        .find(|a| a.ends_with(".rs"))
        .map(|src| absolute(root_dir, Path::new(src)))
        .unwrap_or_default();
    json!({
        "kind": [kind],
        "crate_types": [if kind == "lib" { "lib" } else { "bin" }],
        "name": name,
        "src_path": src_path,
        "edition": arg_value(args, "--edition").unwrap_or("2015"),
        "doc": kind != "test",
        "doctest": kind == "lib",
        "test": true,
    })
}

fn profile(args: &[String]) -> Value {
    let opt_level = codegen(args, "opt-level").unwrap_or("0");
    let debuginfo: Value = match codegen(args, "debuginfo").unwrap_or("0") {
        level if level.parse::<u8>().is_ok() => json!(level.parse::<u8>().unwrap()),
        level => json!(level),
    };
    let on = |value: Option<&str>, default: bool| {
        value.map_or(default, |v| matches!(v, "on" | "yes" | "y" | "true"))
    };
    let unoptimized = opt_level == "0";
    json!({
        "opt_level": opt_level,
        "debuginfo": debuginfo,
        "debug_assertions": on(codegen(args, "debug-assertions"), unoptimized),
        "overflow_checks": on(codegen(args, "overflow-checks"), unoptimized),
        "test": true,
    })
}

/// The features rustc got as `--cfg feature="…"`.
fn features(args: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg != "--cfg" {
            continue;
        }
        if let Some(name) = iter
            .next()
            .and_then(|cfg| cfg.strip_prefix("feature=\""))
            .and_then(|rest| rest.strip_suffix('"'))
        {
            found.push(name.to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_units_map_to_the_cargo_target_they_test() {
        let a = args(&["src/lib.rs", "--edition", "2024"]);
        let lib = target("my_pkg_unit_test", "my-pkg", &a, Path::new("/w"));
        assert_eq!(lib["kind"][0], "lib");
        assert_eq!(lib["name"], "my_pkg");
        assert_eq!(lib["edition"], "2024");
        assert_eq!(lib["src_path"], json!(Path::new("/w").join("src/lib.rs")));
        assert_eq!(
            target("cli_bin_test", "my-pkg", &a, Path::new("/w"))["kind"][0],
            "bin"
        );
        let it = target("smoke", "my-pkg", &a, Path::new("/w"));
        assert_eq!(
            (it["kind"][0].clone(), it["name"].clone()),
            (json!("test"), json!("smoke"))
        );
    }

    #[test]
    fn profile_and_features_come_from_the_rustc_arguments() {
        let a = args(&[
            "-C",
            "opt-level=3",
            "-C",
            "debuginfo=2",
            "--cfg",
            "feature=\"extra\"",
            "--cfg",
            "test",
        ]);
        let p = profile(&a);
        assert_eq!(p["opt_level"], "3");
        assert_eq!(p["debuginfo"], 2);
        assert_eq!(p["debug_assertions"], false);
        assert_eq!(p["test"], true);
        assert_eq!(features(&a), ["extra"]);
        assert_eq!(profile(&args(&[]))["debug_assertions"], true);
    }
}

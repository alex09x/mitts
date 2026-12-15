/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 295: ahash 0.8.15 declares `getrandom = ">=0.3.1, <0.5"` and, for wasm32 only,
//! `getrandom = "0.4"`; mise's and LanceDB's lockfiles list both `getrandom 0.3.4` and
//! `getrandom 0.4.3` under ahash. Both satisfy the general declaration, and Mitts failed
//! with "Ambiguous dependency 'getrandom'". Cargo locks the edge to the first matching
//! entry of ahash's lockfile list (0.3.4 on Linux); the wasm32 declaration still picks 0.4.3.

use mitts::adapter::rust::features::PackageFeatureContext;
use mitts::adapter::rust::features_helpers::FeatureGraphIndex;
use mitts::adapter::rust::manifest::{CargoToml, TomlDependency};
use mitts::adapter::RustBuildOptions;

const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

const AHASH: &str = r#"[package]
name = "ahash"
version = "0.8.15"
edition = "2018"

[dependencies.getrandom]
version = ">=0.3.1, <0.5"
optional = true

[target.'cfg(target_arch = "wasm32")'.dependencies.getrandom]
version = "0.4"
"#;

fn manifest(name: &str, version: &str) -> CargoToml {
    CargoToml::parse(&format!(
        "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"
    ))
    .expect("fixture manifest parses")
}

/// Resolves ahash's `getrandom` with `hint`, the lockfile listing `lock_order`.
fn resolve(hint: &TomlDependency, lock_order: &[&str]) -> Result<Option<String>, String> {
    let ahash = CargoToml::parse(AHASH).expect("ahash manifest parses");
    let (old, new) = (
        manifest("getrandom", "0.3.4"),
        manifest("getrandom", "0.4.3"),
    );
    let locked: Vec<String> = lock_order
        .iter()
        .map(|v| format!("getrandom {v} ({REGISTRY})"))
        .collect();
    let packages = [
        PackageFeatureContext {
            name: "ahash",
            version: "0.8.15",
            source: Some(REGISTRY),
            is_workspace: false,
            is_root: false,
            toml: &ahash,
            dependencies: &locked,
        },
        PackageFeatureContext {
            name: "getrandom",
            version: "0.3.4",
            source: Some(REGISTRY),
            is_workspace: false,
            is_root: false,
            toml: &old,
            dependencies: &[],
        },
        PackageFeatureContext {
            name: "getrandom",
            version: "0.4.3",
            source: Some(REGISTRY),
            is_workspace: false,
            is_root: false,
            toml: &new,
            dependencies: &[],
        },
    ];
    let opt = RustBuildOptions::default();
    let index = FeatureGraphIndex::build(&packages, &opt);
    index
        .resolve_dep_id_with_hint(0, "getrandom", Some(hint))
        .map_err(|e| e.to_string())
}

fn general() -> TomlDependency {
    CargoToml::parse(AHASH).unwrap().dependencies["getrandom"].clone()
}

fn wasm_only() -> TomlDependency {
    TomlDependency::Simple("0.4".to_string())
}

#[test]
fn a_declaration_both_locked_versions_satisfy_takes_the_first_lockfile_entry() {
    let id = resolve(&general(), &["0.3.4", "0.4.3"])
        .expect("not ambiguous")
        .expect("active");
    assert!(id.contains("getrandom@0.3.4"), "Cargo links 0.3.4: {id}");
}

#[test]
fn a_declaration_only_one_version_satisfies_still_takes_that_one() {
    let id = resolve(&wasm_only(), &["0.3.4", "0.4.3"])
        .expect("not ambiguous")
        .expect("active");
    assert!(id.contains("getrandom@0.4.3"), "{id}");
}

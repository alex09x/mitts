/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A target as Cargo describes it, in its JSON messages and in `cargo metadata`.

use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::manifest_models::{DiscoveredTarget, TestRole};
use crate::adapter::rust::types::{PlannedCompilationUnit, Tested};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Library,
    Binary,
    Example,
    Test,
    Bench,
    BuildScript,
}

/// What `[lib]`, `[[bin]]`, `[[example]]`, `[[test]]` or `[[bench]]` say about a target.
#[derive(Default)]
struct Declared<'a> {
    crate_types: &'a [String],
    required_features: Option<&'a Vec<String>>,
    test: Option<bool>,
    doc: Option<bool>,
    doctest: Option<bool>,
}

impl<'a> Declared<'a> {
    fn of(manifest: &'a CargoToml, kind: Kind, name: &str) -> Self {
        let tables = match kind {
            Kind::Library => {
                return manifest
                    .lib
                    .as_ref()
                    .map_or_else(Self::default, |lib| Self {
                        crate_types: &lib.crate_type,
                        required_features: None,
                        test: lib.test,
                        doc: lib.doc,
                        doctest: lib.doctest,
                    })
            }
            Kind::Binary => {
                let table = manifest.bin.iter().find(|bin| bin.name == name);
                return table.map_or_else(Self::default, |bin| Self {
                    crate_types: &[],
                    required_features: bin.required_features.as_ref(),
                    test: bin.test,
                    doc: bin.doc,
                    doctest: None,
                });
            }
            Kind::Example => &manifest.example,
            Kind::Test => &manifest.test,
            Kind::Bench => &manifest.bench,
            Kind::BuildScript => return Self::default(),
        };
        let table = tables.iter().find(|table| table.name == name);
        table.map_or_else(Self::default, |table| Self {
            crate_types: &table.crate_type,
            required_features: table.required_features.as_ref(),
            test: table.test,
            doc: table.doc,
            doctest: None,
        })
    }
}

fn describe(manifest: &CargoToml, kind: Kind, name: &str, src: &Path, edition: &str) -> Value {
    let declared = Declared::of(manifest, kind, name);
    let list = |one: &str| vec![one.to_string()];
    let crate_types = match kind {
        Kind::Library if manifest.lib.as_ref().and_then(|l| l.proc_macro) == Some(true) => {
            list("proc-macro")
        }
        Kind::Library if declared.crate_types.is_empty() => list("lib"),
        Kind::Library => declared.crate_types.to_vec(),
        Kind::Example if !declared.crate_types.is_empty() => declared.crate_types.to_vec(),
        _ => list("bin"),
    };
    let (test, doc) = match kind {
        Kind::Library | Kind::Binary => (true, true),
        Kind::Test => (true, false),
        Kind::Example | Kind::Bench | Kind::BuildScript => (false, false),
    };
    let doctested = kind == Kind::Library
        && crate_types
            .iter()
            .any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "proc-macro"));
    let mut value = json!({
        "kind": match kind {
            Kind::Library => crate_types.clone(),
            Kind::Binary => list("bin"),
            Kind::Example => list("example"),
            Kind::Test => list("test"),
            Kind::Bench => list("bench"),
            Kind::BuildScript => list("custom-build"),
        },
        "crate_types": crate_types,
        "name": name,
        // As Cargo: without `.` and `..`, and with the separators of the platform.
        "src_path": crate::adapter::rust::planner_paths::normalize_lexically(src),
        "edition": edition,
        "doc": declared.doc.unwrap_or(doc),
        "doctest": doctested && declared.doctest.unwrap_or(true),
        "test": declared.test.unwrap_or(test),
    });
    // Cargo leaves the field out when the manifest does not set it; a `null` there made
    // cargo-nextest reject the whole document (#344).
    if let Some(features) = declared.required_features {
        value["required-features"] = json!(features);
    }
    value
}

/// A target found in the package of `manifest`.
pub fn of_target(manifest: &CargoToml, target: &DiscoveredTarget) -> Value {
    let kind = match (target.kind.as_str(), &target.test_role) {
        ("bin", _) => Kind::Binary,
        ("example", _) => Kind::Example,
        ("test", Some(TestRole::Bench)) => Kind::Bench,
        ("test", _) => Kind::Test,
        _ => Kind::Library,
    };
    let edition = target.edition.as_deref().unwrap_or("2015");
    describe(manifest, kind, &target.name, &target.src_path, edition)
}

/// The build script of the package of `manifest`.
pub fn of_build_script(manifest: &CargoToml, script: &Path) -> Value {
    let package = manifest.package.as_ref();
    let edition = package.and_then(|p| p.edition.as_deref());
    let (name, edition) = ("build-script-build", edition.unwrap_or("2015"));
    describe(manifest, Kind::BuildScript, name, script, edition)
}

/// The target `unit` compiles; the library or binary itself for its unit tests.
pub fn of_unit(unit: &PlannedCompilationUnit) -> Value {
    let manifest = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let (kind, name) = match (&unit.tested, unit.kind.as_str()) {
        (Some(Tested::Library(name)), _) => (Kind::Library, name),
        (Some(Tested::Binary(name)), _) => (Kind::Binary, name),
        (Some(Tested::Example), _) | (None, "example") => (Kind::Example, &unit.target_name),
        (Some(Tested::Bench), _) => (Kind::Bench, &unit.target_name),
        (None, "test" | "custom-test") => (Kind::Test, &unit.target_name),
        (None, "bin") => (Kind::Binary, &unit.target_name),
        (None, "custom-build" | "build-script") => {
            return of_build_script(&manifest, &unit.src_path)
        }
        (None, _) => (Kind::Library, &unit.target_name),
    };
    let edition = unit.edition.as_deref().unwrap_or("2015");
    let mut value = describe(&manifest, kind, name, &unit.src_path, edition);
    // `mitts rustc --crate-type` wins over the manifest.
    let is_plain = matches!(unit.kind.as_str(), "lib" | "proc-macro");
    if kind == Kind::Library && unit.tested.is_none() && !is_plain {
        let types: Vec<&str> = unit.kind.split(',').map(str::trim).collect();
        value["kind"] = json!(types);
        value["crate_types"] = json!(types);
    }
    value
}

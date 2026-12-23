/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What `mitts doc` documents, selected as `cargo doc` does (#402): the targets named on the
//! command line, or the libraries, binaries and examples the manifest documents, and the
//! libraries they depend on.

use super::DocArgs;
use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::planner_units::is_library_kind;
use crate::adapter::rust::types::{PlannedCompilationUnit, Tested};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

impl DocArgs {
    /// Whether the command line names targets.
    pub(super) fn names_targets(&self) -> bool {
        self.lib
            || self.bins
            || self.examples
            || self.tests
            || self.benches
            || self.all_targets
            || [&self.bin, &self.example, &self.test, &self.bench]
                .iter()
                .any(|names| !names.is_empty())
    }

    /// Whether the command line names the target of `unit`.
    fn names(&self, unit: &PlannedCompilationUnit) -> bool {
        let one_of = |names: &[String]| names.contains(&unit.target_name);
        self.all_targets
            || match unit.kind.as_str() {
                "bin" => self.bins || one_of(&self.bin),
                "example" => self.examples || one_of(&self.example),
                "test" | "custom-test" => {
                    self.tests || self.benches || one_of(&self.test) || one_of(&self.bench)
                }
                _ => self.lib,
            }
    }
}

fn is_library(unit: &PlannedCompilationUnit) -> bool {
    unit.kind == "proc-macro" || is_library_kind(&unit.kind)
}

fn crate_name(unit: &PlannedCompilationUnit) -> String {
    unit.target_name.replace('-', "_")
}

/// The manifest's `doc` for the target of `unit`. Without one, a library or a binary is
/// documented and anything else is not.
fn documented(unit: &PlannedCompilationUnit) -> bool {
    let manifest = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let name = &unit.target_name;
    match unit.kind.as_str() {
        "bin" => {
            let declared = manifest.bin.iter().find(|t| t.name == *name);
            declared.and_then(|t| t.doc).unwrap_or(true)
        }
        "example" => {
            let declared = manifest.example.iter().find(|t| t.name == *name);
            declared.and_then(|t| t.doc).unwrap_or(false)
        }
        _ if is_library(unit) => manifest.lib.and_then(|lib| lib.doc).unwrap_or(true),
        _ => false,
    }
}

/// The examples with `doc = true` in the packages `dirs`: `cargo doc` documents them along with
/// the libraries and binaries.
pub(super) fn documented_examples(dirs: &[PathBuf]) -> Vec<String> {
    dirs.iter()
        .filter_map(|dir| CargoToml::from_file(&dir.join("Cargo.toml")).ok())
        .flat_map(|manifest| manifest.example)
        .filter(|example| example.doc == Some(true))
        .map(|example| example.name)
        .collect()
}

/// The units a unit is linked with, by id.
pub(super) type Linked<'a> = &'a dyn Fn(&PlannedCompilationUnit) -> Vec<String>;

/// The units to document: the dependencies first (with `linked`, which finds them), then the
/// selected targets, and one for each crate name, since the name is the directory in
/// `target/doc`.
pub(super) fn selected(
    units: &[PlannedCompilationUnit],
    args: &DocArgs,
    linked: Option<Linked<'_>>,
) -> Vec<PlannedCompilationUnit> {
    // A binary called like its library would replace the library's pages.
    let libraries: HashSet<(&str, String)> = units
        .iter()
        .filter(|unit| is_library(unit))
        .map(|unit| (unit.package_id.as_str(), crate_name(unit)))
        .collect();
    let roots: Vec<&PlannedCompilationUnit> = units
        .iter()
        .filter(|unit| unit.is_primary)
        // Unit tests are the library or binary once more.
        .filter(|unit| !matches!(unit.tested, Some(Tested::Library(_) | Tested::Binary(_))))
        .filter(|unit| {
            if args.names_targets() {
                args.names(unit)
            } else {
                let hidden = unit.kind == "bin"
                    && libraries.contains(&(unit.package_id.as_str(), crate_name(unit)));
                documented(unit) && !hidden
            }
        })
        .collect();
    let mut chosen = roots.clone();
    if let Some(linked) = linked {
        chosen.extend(dependencies(units, &roots, linked));
    }
    let is_root: HashSet<String> = roots.iter().map(|unit| unit.unit_id()).collect();

    // As in Cargo, a selected target wins, then the build for the target over the one for the
    // host, then the newest version.
    let rank = |unit: &PlannedCompilationUnit| {
        (
            !is_root.contains(&unit.unit_id()),
            unit.for_host,
            Reverse(semver::Version::parse(&unit.version).ok()),
        )
    };
    let mut by_name: BTreeMap<String, &PlannedCompilationUnit> = BTreeMap::new();
    for unit in chosen {
        by_name
            .entry(crate_name(unit))
            .and_modify(|best| {
                if rank(unit) < rank(best) {
                    *best = unit;
                }
            })
            .or_insert(unit);
    }
    let mut out: Vec<PlannedCompilationUnit> = by_name.into_values().cloned().collect();
    out.sort_by_key(|unit| is_root.contains(&unit.unit_id()));
    out
}

/// The documented libraries that `roots` and those libraries themselves depend on.
fn dependencies<'a>(
    units: &'a [PlannedCompilationUnit],
    roots: &[&'a PlannedCompilationUnit],
    linked: Linked<'_>,
) -> Vec<&'a PlannedCompilationUnit> {
    let by_id: HashMap<String, &PlannedCompilationUnit> =
        units.iter().map(|unit| (unit.unit_id(), unit)).collect();
    let mut found: HashMap<String, &PlannedCompilationUnit> = HashMap::new();
    let mut walked: HashSet<String> = HashSet::new();
    let mut open = roots.to_vec();
    while let Some(unit) = open.pop() {
        for id in linked(unit) {
            let Some(dependency) = by_id.get(&id).copied().filter(|unit| is_library(unit)) else {
                continue;
            };
            // A binary's own library is not documented for it, only what the package needs.
            if dependency.package_id != unit.package_id {
                if !documented(dependency) {
                    continue;
                }
                found.insert(id.clone(), dependency);
            }
            if walked.insert(id) {
                open.push(dependency);
            }
        }
    }
    found.into_values().collect()
}

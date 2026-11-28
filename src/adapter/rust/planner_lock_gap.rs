/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Optional dependencies a build turns on that `Cargo.lock` does not hold (issue 223).
//!
//! Cargo writes the optional dependencies of a registry or git package into the lock only
//! for the features the workspace itself turns on. `--features slint/mcp` on the command
//! line turns on more: Cargo resolves the missing packages in memory for that build and
//! leaves the lock as it is. Mitts planned from the lock alone, so such a dependency was
//! dropped, or a build script failed for want of its build-dependency
//! (`pbjson-build` for `i-slint-backend-testing`).

use super::lockfile::CargoLockPackage;
use super::manifest::{CargoToml, TomlDependency};
use super::types::PlannedCompilationUnit;
use std::collections::HashMap;
use std::path::PathBuf;

/// The first active optional dependency a package's lock entry lacks, as
/// `"package version needs dep"`; `None` when the lock covers the build.
pub(crate) fn first_missing(
    units: &[PlannedCompilationUnit],
    resolved: &[(&CargoLockPackage, bool, PathBuf, CargoToml)],
) -> Option<String> {
    let mut features_of: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    for unit in units {
        let entry = features_of
            .entry((unit.package_name.as_str(), unit.version.as_str()))
            .or_default();
        entry.extend(unit.features.iter().map(String::as_str));
    }
    for (pkg, _, _, toml) in resolved {
        let Some(features) = features_of.get(&(pkg.name.as_str(), pkg.version.as_str())) else {
            continue;
        };
        for (key, package) in active_optional(toml, features) {
            let locked = pkg
                .dependencies
                .iter()
                .any(|d| d.split(' ').next() == Some(package));
            if !locked {
                return Some(format!("{} {} needs {key}", pkg.name, pkg.version));
            }
        }
    }
    None
}

/// `(key, package name)` of every optional normal or build dependency `features` turn on,
/// for any target: the lock is the same for every platform.
fn active_optional<'a>(toml: &'a CargoToml, features: &[&str]) -> Vec<(&'a str, &'a str)> {
    let tables = [&toml.dependencies, &toml.build_dependencies]
        .into_iter()
        .chain(
            toml.target
                .values()
                .flat_map(|t| [&t.dependencies, &t.build_dependencies]),
        );
    let mut found = Vec::new();
    for (key, dep) in tables.flatten() {
        let TomlDependency::Detailed(d) = dep else {
            continue;
        };
        if d.optional != Some(true) {
            continue;
        }
        let on = features
            .iter()
            .any(|f| *f == key || f.strip_prefix("dep:") == Some(key.as_str()));
        if on {
            found.push((key.as_str(), d.package_name.as_deref().unwrap_or(key)));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toml(text: &str) -> CargoToml {
        CargoToml::parse(text).unwrap()
    }

    fn package(deps: &[&str]) -> CargoLockPackage {
        CargoLockPackage {
            name: "testing".into(),
            version: "1.0.0".into(),
            source: Some("git+https://example.invalid/x#abc".into()),
            checksum: None,
            dependencies: deps.iter().map(|d| d.to_string()).collect(),
        }
    }

    fn unit(features: &[&str]) -> PlannedCompilationUnit {
        PlannedCompilationUnit {
            package_name: "testing".into(),
            version: "1.0.0".into(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        }
    }

    const MANIFEST: &str = "[package]\nname = \"testing\"\nversion = \"1.0.0\"\n\
        [features]\nmcp = [\"pbjson-build\"]\n\
        [build-dependencies]\npbjson-build = { version = \"0.9\", optional = true }\n\
        cfg_aliases = \"0.2\"\n";

    #[test]
    fn an_active_optional_build_dependency_missing_from_the_lock_is_named() {
        let pkg = package(&["cfg_aliases"]);
        let resolved = vec![(&pkg, false, PathBuf::new(), toml(MANIFEST))];
        assert_eq!(
            first_missing(&[unit(&["mcp", "pbjson-build"])], &resolved).as_deref(),
            Some("testing 1.0.0 needs pbjson-build")
        );
    }

    #[test]
    fn an_inactive_or_locked_optional_dependency_is_fine() {
        let pkg = package(&["cfg_aliases"]);
        let resolved = vec![(&pkg, false, PathBuf::new(), toml(MANIFEST))];
        assert_eq!(first_missing(&[unit(&[])], &resolved), None);

        let pkg = package(&["cfg_aliases", "pbjson-build 0.9.0"]);
        let resolved = vec![(&pkg, false, PathBuf::new(), toml(MANIFEST))];
        assert_eq!(
            first_missing(&[unit(&["mcp", "pbjson-build"])], &resolved),
            None
        );
    }
}

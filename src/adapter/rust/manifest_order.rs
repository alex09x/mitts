/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependencies of a manifest in the order in which Cargo has them. The tables themselves have
//! none, and where two graphs answer all requirements, the order decides which one is found.

use std::collections::HashMap;

use super::manifest::CargoToml;
use super::manifest_models::TomlDependency;

pub(crate) struct Declared<'a> {
    /// The key in the table.
    pub(crate) name: &'a String,
    pub(crate) dep: &'a TomlDependency,
    /// `None`, `build` or `dev`, as in a registry index.
    pub(crate) kind: Option<&'static str>,
    pub(crate) target: Option<&'a String>,
}

type Table = HashMap<String, TomlDependency>;

/// Normal, development and build dependencies, then those of each platform.
pub(crate) fn dependencies(toml: &CargoToml) -> Vec<Declared<'_>> {
    let mut tables: Vec<(&Table, Option<&'static str>, Option<&String>)> = vec![
        (&toml.dependencies, None, None),
        (&toml.dev_dependencies, Some("dev"), None),
        (&toml.build_dependencies, Some("build"), None),
    ];
    let mut targets: Vec<_> = toml.target.iter().collect();
    targets.sort_by_key(|(target, _)| *target);
    for (target, of_target) in targets {
        tables.extend([
            (&of_target.dependencies, None, Some(target)),
            (&of_target.build_dependencies, Some("build"), Some(target)),
            (&of_target.dev_dependencies, Some("dev"), Some(target)),
        ]);
    }
    let mut all = Vec::new();
    for (table, kind, target) in tables {
        let mut deps: Vec<_> = table.iter().collect();
        deps.sort_by_key(|(name, _)| *name);
        all.extend(deps.into_iter().map(|(name, dep)| Declared {
            name,
            dep,
            kind,
            target,
        }));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_is_that_of_cargo() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = temp.path().join("Cargo.toml");
        let text = "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\
             [target.'cfg(windows)'.dependencies]\nw = \"1\"\n\
             [target.'cfg(unix)'.dev-dependencies]\nud = \"1\"\n\
             [target.'cfg(unix)'.build-dependencies]\nub = \"1\"\n\
             [build-dependencies]\nb = \"1\"\n[dev-dependencies]\nd = \"1\"\n\
             [dependencies]\nz = \"1\"\ny = \"1\"\n";
        std::fs::write(&manifest, text).unwrap();
        let toml = CargoToml::from_file(&manifest).unwrap();
        let all = dependencies(&toml);
        let names: Vec<&str> = all.iter().map(|declared| declared.name.as_str()).collect();
        assert_eq!(names, ["y", "z", "d", "b", "ub", "ud", "w"]);
        assert_eq!(all[4].kind, Some("build"));
        assert_eq!(all[4].target.unwrap(), "cfg(unix)");
    }
}

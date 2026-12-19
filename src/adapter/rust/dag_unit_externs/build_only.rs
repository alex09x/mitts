// Mitts Build — host packages a library reaches only through its build script
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::manifest::{CargoToml, TomlDependency};
use std::collections::HashSet;

/// The packages (normalized names) a unit's own crate may name: its normal and dev
/// dependencies, in every target table left after the platform filter.
pub(super) fn linked_packages(toml: &CargoToml) -> HashSet<String> {
    let tables = std::iter::once(&toml.dependencies)
        .chain(std::iter::once(&toml.dev_dependencies))
        .chain(
            toml.target
                .values()
                .flat_map(|t| [&t.dependencies, &t.dev_dependencies]),
        );
    let mut names = HashSet::new();
    for (alias, dep) in tables.flatten() {
        let real = match dep {
            TomlDependency::Detailed(d) => d.package_name.as_deref().unwrap_or(alias),
            _ => alias,
        };
        names.insert(real.replace('-', "_"));
    }
    names
}

/// A dependency a non-host crate gets no `--extern` for: a package built for the host
/// that the crate does not depend on. Only its build script uses it (Cargo passes a
/// build-dependency to build.rs alone). Under `-Z build-std` such a library was
/// compiled against the toolchain's std, and naming it would bring in a second std.
pub(super) fn is_build_script_only(
    dep_id: &str,
    consumer_for_host: bool,
    build_script: bool,
    norm_pkg: &str,
    linked: &HashSet<String>,
) -> bool {
    !build_script && !consumer_for_host && dep_id.ends_with(":host") && !linked.contains(norm_pkg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toml(text: &str) -> CargoToml {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_build_dependency_alone_is_not_linked() {
        let m = toml(
            "[package]\nname='a'\nversion='0.1.0'\n[dependencies]\nlog='0.4'\n\
             x = { package = 'serde-json', version = '1' }\n\
             [target.'cfg(unix)'.dependencies]\nlibc='0.2'\n[build-dependencies]\nautocfg='1'\n",
        );
        let mut built = m.clone();
        built.build_dependencies.clear();
        let linked = linked_packages(&built);
        assert!(linked.contains("log") && linked.contains("serde_json") && linked.contains("libc"));
        let host = "autocfg@1.5.0::lib:autocfg:host";
        assert!(is_build_script_only(host, false, false, "autocfg", &linked));
        // The build script itself, and a crate built for the host, keep it.
        assert!(!is_build_script_only(host, false, true, "autocfg", &linked));
        assert!(!is_build_script_only(host, true, false, "autocfg", &linked));
        // A host package the crate does depend on (a proc macro) keeps its --extern.
        let derive = "serde_derive@1.0.0::proc-macro:serde_derive:host";
        let linked: HashSet<String> = ["serde_derive".to_string()].into();
        assert!(!is_build_script_only(
            derive,
            false,
            false,
            "serde_derive",
            &linked
        ));
    }
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names a unit's crate has.
//!
//! Mitts calls the unit tests of a library `<package>_unit_test` and those of a binary
//! `<binary>_bin_test`, to tell the units of a plan apart. rustc compiles them under the name
//! of the library or binary itself, as with Cargo: it is in `module_path!()`, in the targets
//! of log messages and in the names of insta's snapshot files (#399).

use super::manifest::CargoToml;
use super::manifest_models::{DiscoveredTarget, TestRole};
use super::types::{PlannedCompilationUnit, Tested};

/// What the test executable `target` of the package of `manifest` belongs to.
pub(super) fn tested_by(target: &DiscoveredTarget, manifest: &CargoToml) -> Option<Tested> {
    match target.test_role.as_ref()? {
        TestRole::LibUnit => {
            let declared = manifest.lib.as_ref().and_then(|lib| lib.name.clone());
            let package = manifest.package.as_ref().map(|p| p.name.replace('-', "_"));
            declared.or(package).map(Tested::Library)
        }
        TestRole::BinUnit(name) => Some(Tested::Binary(name.clone())),
        TestRole::Example(_) => Some(Tested::Example),
        TestRole::Bench => Some(Tested::Bench),
        TestRole::Integration => None,
    }
}

/// `CARGO_BIN_NAME` as Cargo sets it: for a binary or example, also when it is compiled as a
/// test. difftastic's `env!("CARGO_BIN_NAME")` in `src/main.rs` failed under `mitts test`.
pub fn cargo_bin_name(unit: &PlannedCompilationUnit) -> Option<String> {
    match &unit.tested {
        Some(Tested::Binary(name)) => Some(name.clone()),
        Some(Tested::Example) => Some(unit.target_name.clone()),
        Some(Tested::Library(_) | Tested::Bench) => None,
        None => matches!(unit.kind.as_str(), "bin" | "example" | "custom-test")
            .then(|| unit.target_name.clone()),
    }
}

/// The name rustc compiles the unit's crate under (`--crate-name`, `CARGO_CRATE_NAME`).
pub fn crate_name(unit: &PlannedCompilationUnit) -> String {
    match &unit.tested {
        Some(Tested::Library(name) | Tested::Binary(name)) => name,
        Some(Tested::Example | Tested::Bench) | None => &unit.target_name,
    }
    .replace('-', "_")
}

/// The crate name when versions before 0.6.9 compiled the unit under another one: what they
/// compiled still says it and must not be reused.
pub(crate) fn corrected_name(unit: &PlannedCompilationUnit) -> Option<String> {
    let before = if unit.kind == "test" && unit.target_name.ends_with("_unit_test") {
        &unit.package_name
    } else {
        &unit.target_name
    };
    Some(crate_name(unit)).filter(|name| *name != before.replace('-', "_"))
}

/// What stands between the crate name and the key in the names of a unit test's files
/// (`kit-libtest-<key>.pdb`) now that the crate has the name of the library or binary, whose
/// files lie in the same directory. `None` for a test that had its name before.
pub(crate) fn file_name_role(unit: &PlannedCompilationUnit) -> Option<&'static str> {
    corrected_name(unit)?;
    match unit.tested.as_ref()? {
        Tested::Library(_) => Some("libtest"),
        Tested::Binary(_) => Some("bintest"),
        Tested::Example | Tested::Bench => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_tests_have_the_name_of_what_they_test() {
        let unit = |kind: &str, target: &str, tested: Option<Tested>| PlannedCompilationUnit {
            package_name: "my-kit".into(),
            kind: kind.into(),
            target_name: target.into(),
            tested,
            ..Default::default()
        };
        let library = |name: &str| Some(Tested::Library(name.into()));
        let binary = |name: &str| Some(Tested::Binary(name.into()));
        for (unit, krate, bin, role, corrected) in [
            (
                unit("test", "my_kit_unit_test", library("engine")),
                ("engine", None, Some("libtest"), Some("engine")),
            ),
            // The library's own name is the package's: its tests keep the name they had.
            (
                unit("test", "my_kit_unit_test", library("my_kit")),
                ("my_kit", None, None, None),
            ),
            (
                unit("custom-test", "my_kit_unit_test", library("my_kit")),
                ("my_kit", None, Some("libtest"), Some("my_kit")),
            ),
            (
                unit("test", "my_tool_bin_test", binary("my-tool")),
                ("my_tool", Some("my-tool"), Some("bintest"), Some("my_tool")),
            ),
            // Integration tests with such a name were taken for the library's.
            (
                unit("test", "x_unit_test", None),
                ("x_unit_test", None, None, Some("x_unit_test")),
            ),
            (unit("test", "it-b", None), ("it_b", None, None, None)),
            (
                unit("bin", "my-tool", None),
                ("my_tool", Some("my-tool"), None, None),
            ),
            (unit("lib", "engine", None), ("engine", None, None, None)),
        ]
        .map(|(unit, (krate, bin, role, corrected))| (unit, krate, bin, role, corrected))
        {
            let name = &unit.target_name;
            assert_eq!(crate_name(&unit), krate, "{name}");
            assert_eq!(cargo_bin_name(&unit).as_deref(), bin, "{name}");
            assert_eq!(file_name_role(&unit), role, "{name}");
            assert_eq!(corrected_name(&unit).as_deref(), corrected, "{name}");
        }
    }
}

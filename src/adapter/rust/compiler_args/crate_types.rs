/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

/// The `--crate-type` values of `unit`: those of an example that is a library, else
/// [`for_unit_kind`].
pub(crate) fn of(unit: &crate::adapter::rust::types::PlannedCompilationUnit) -> Vec<&str> {
    if unit.library_example.is_empty() {
        return for_unit_kind(&unit.kind);
    }
    let mut types = Vec::new();
    for crate_type in &unit.library_example {
        let crate_type = match crate_type.as_str() {
            "lib" => "rlib",
            other => other,
        };
        if !types.contains(&crate_type) {
            types.push(crate_type);
        }
    }
    types
}

/// The `--crate-type` values of a library unit that also builds a native library, or none for a
/// plain library (rustc then defaults to an rlib). `lib` in a manifest's `crate-type` list is
/// the Rust library, an rlib; it must be passed on as such, or the unit builds no rlib and
/// dependents find only the cdylib, which carries no Rust metadata.
pub(crate) fn for_unit_kind(kind: &str) -> Vec<&str> {
    let kinds: Vec<_> = kind.split(',').map(str::trim).collect();
    let has_native_type = kinds
        .iter()
        .any(|kind| matches!(*kind, "dylib" | "cdylib" | "staticlib"));
    if !has_native_type {
        return Vec::new();
    }
    let mut types: Vec<&str> = Vec::new();
    for kind in kinds {
        let crate_type = match kind {
            "lib" | "rlib" => "rlib",
            "dylib" | "cdylib" | "staticlib" => kind,
            _ => continue,
        };
        if !types.contains(&crate_type) {
            types.push(crate_type);
        }
    }
    types
}

/// Whether a library unit with native crate types (`types`, from [`for_unit_kind`]) names its
/// outputs with the unit's `-C extra-filename`: a registry or git package's do, as under Cargo.
/// Without the suffix, two builds of one such crate (its host and target variants, or two
/// feature sets) wrote the same `lib<name>.rlib` into the dependency directory, and a
/// dependent compiled against one met the other: E0463 "can't find crate" (`oxc_sourcemap`, a
/// `lib` + `cdylib`). A path package's stay unsuffixed, where Mitts places them by their plain
/// names (`target/<profile>/lib<name>.a`), and so does a WebAssembly cdylib, whose module Mitts
/// places as `<name>.wasm`.
pub(crate) fn suffixed(types: &[&str], path_package: bool, triple: &str) -> bool {
    let wasm = matches!(triple.split('-').next(), Some("wasm32" | "wasm64"));
    !path_package && !(wasm && types.contains(&"cdylib"))
}

/// Whether the package of a unit comes from a path (a workspace member or a `path`
/// dependency), going by its Cargo package id.
pub(crate) fn is_path_package(unit: &crate::adapter::rust::types::PlannedCompilationUnit) -> bool {
    unit.is_workspace || unit.package_id.contains("(path+")
}

#[cfg(test)]
mod tests {
    use super::{for_unit_kind, suffixed};

    #[test]
    fn registry_libraries_with_native_types_are_suffixed_as_under_cargo() {
        let host = "x86_64-unknown-linux-gnu";
        assert!(suffixed(&["rlib", "cdylib"], false, host));
        assert!(suffixed(&["rlib", "staticlib"], false, host));
        assert!(!suffixed(&["rlib", "staticlib"], true, host));
        assert!(!suffixed(&["rlib", "cdylib"], true, host));
        assert!(!suffixed(&["dylib"], true, host));
        assert!(!suffixed(
            &["rlib", "cdylib"],
            false,
            "wasm32-unknown-unknown"
        ));
    }

    #[test]
    fn lib_is_an_rlib_next_to_native_types() {
        assert_eq!(
            for_unit_kind("lib,cdylib,staticlib"),
            ["rlib", "cdylib", "staticlib"]
        );
        assert_eq!(
            for_unit_kind("staticlib,cdylib,rlib"),
            ["staticlib", "cdylib", "rlib"]
        );
        assert_eq!(for_unit_kind("lib,rlib,cdylib"), ["rlib", "cdylib"]);
    }

    #[test]
    fn a_plain_library_passes_no_crate_type() {
        assert!(for_unit_kind("lib").is_empty());
        assert!(for_unit_kind("rlib").is_empty());
        assert!(for_unit_kind("bin").is_empty());
    }

    #[test]
    fn only_native_types_without_an_rlib_stay_so() {
        assert_eq!(for_unit_kind("cdylib"), ["cdylib"]);
        assert_eq!(for_unit_kind("cdylib,staticlib"), ["cdylib", "staticlib"]);
    }
}

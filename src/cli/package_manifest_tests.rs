/*
 * Mitts Build — tests of the published Cargo.toml
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{dependencies_rewritten, normalize};

fn normalized(manifest: &str, files: &[&str]) -> (toml::Table, Vec<String>) {
    let dir = std::path::Path::new(".");
    let (bytes, warnings) = normalize(manifest.as_bytes(), dir, &|p| files.contains(&p)).unwrap();
    (
        toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap(),
        warnings,
    )
}

#[test]
fn targets_whose_files_are_left_out_are_dropped_with_a_warning() {
    let manifest = "[package]\nname='feed'\nversion='1.0.0'\nexclude=['benches/*']\n\
        [[bench]]\nname='trades'\nharness=false\n\
        [[bench]]\nname='kept'\npath='perf/kept.rs'\n\
        [[example]]\nname='demo'\n\
        [[bin]]\nname='feed'\n\
        [[test]]\nname='it'\npath='./tests/it/main.rs'\n";
    let files = [
        "src/lib.rs",
        "src/main.rs",
        "perf/kept.rs",
        "tests/it/main.rs",
    ];
    let (table, warnings) = normalized(manifest, &files);
    let benches = table["bench"].as_array().unwrap();
    assert_eq!(benches.len(), 1);
    assert_eq!(benches[0]["name"].as_str(), Some("kept"));
    assert!(table.get("example").is_none(), "{table:?}");
    assert_eq!(table["bin"].as_array().unwrap().len(), 1);
    assert_eq!(table["test"].as_array().unwrap().len(), 1);
    assert_eq!(
        warnings,
        [
            "ignoring example `demo` as `examples/demo.rs` is not included in the published package",
            "ignoring benchmark `trades` as `benches/trades.rs` is not included in the published package",
        ]
    );
}

#[test]
fn a_library_without_its_file_is_dropped_and_sections_cargo_strips_are_gone() {
    let manifest = "[package]\nname='a-b'\nversion='1.0.0'\n[lib]\ncrate-type=['rlib']\n\
        [workspace]\n[patch.crates-io]\nx={path='x'}\n";
    let (table, warnings) = normalized(manifest, &["src/main.rs"]);
    assert!(table.get("lib").is_none() && table.get("workspace").is_none());
    assert!(table.get("patch").is_none());
    assert_eq!(
        warnings,
        ["ignoring library `a_b` as `src/lib.rs` is not included in the published package"]
    );
}

#[test]
fn a_path_or_git_dependency_with_a_version_is_published_as_a_registry_dependency() {
    let manifest = "[package]\nname='outer'\nversion='1.0.0'\n\
        [dependencies]\ninner-sys={path='inner-sys',version='0.1.2',features=['x']}\n\
        serde='1'\n\
        [dev-dependencies]\nhelper={path='helper'}\nfixture={git='https://example.com/f',tag='v1'}\n\
        tested={path='tested',version='2'}\n\
        [target.'cfg(unix)'.build-dependencies]\ngen={git='https://example.com/g',branch='main',version='0.3'}\n";
    assert!(dependencies_rewritten(&toml::from_str(manifest).unwrap()).unwrap());
    let (table, warnings) = normalized(manifest, &["src/lib.rs"]);
    assert!(warnings.is_empty());
    let inner = table["dependencies"]["inner-sys"].as_table().unwrap();
    assert_eq!(inner.get("path"), None);
    assert_eq!(inner["version"].as_str(), Some("0.1.2"));
    assert_eq!(inner["features"].as_array().unwrap().len(), 1);
    assert_eq!(table["dependencies"]["serde"].as_str(), Some("1"));
    let dev = table["dev-dependencies"].as_table().unwrap();
    assert_eq!(dev.keys().collect::<Vec<_>>(), ["tested"]);
    let generator = table["target"]["cfg(unix)"]["build-dependencies"]["gen"]
        .as_table()
        .unwrap();
    assert_eq!(generator.keys().collect::<Vec<_>>(), ["version"]);
}

#[test]
fn a_path_dependency_without_a_version_is_refused_by_name() {
    let manifest =
        "[package]\nname='outer'\nversion='1.0.0'\n[dependencies]\nlocal={path='local'}\n";
    let error = normalize(manifest.as_bytes(), std::path::Path::new("."), &|_| true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("dependency `local` does not specify a version"),
        "{error}"
    );
}

#[test]
fn registry_only_dependencies_are_left_as_they_are() {
    let manifest = "[package]\nname='plain'\nversion='1.0.0'\n[dependencies]\nserde={version='1',features=['derive']}\n";
    assert!(!dependencies_rewritten(&toml::from_str(manifest).unwrap()).unwrap());
}

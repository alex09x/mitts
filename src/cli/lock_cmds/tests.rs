/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn lock(pkgs: &[(&str, &str)]) -> CargoLock {
    CargoLock {
        version: 4,
        packages: pkgs
            .iter()
            .map(|(n, v)| CargoLockPackage {
                name: n.to_string(),
                version: v.to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".into()),
                checksum: None,
                dependencies: Vec::new(),
            })
            .collect(),
        unused_patches: Vec::new(),
    }
}

#[test]
fn changes_are_named_like_cargo() {
    let old = lock(&[("a", "1.0.0"), ("b", "1.0.0"), ("c", "1.0.0")]);
    let new = lock(&[("a", "1.0.1"), ("c", "1.0.0"), ("d", "2.0.0")]);
    assert_eq!(
        diff(Some(&old), &new),
        [
            Change::Updating("a".into(), "1.0.0".into(), "1.0.1".into()),
            Change::Removing("b".into(), "1.0.0".into()),
            Change::Adding("d".into(), "2.0.0".into()),
        ]
    );
}

#[test]
fn a_selected_package_and_with_recursive_its_dependencies_are_freed() {
    let mut old = lock(&[("a", "1.0.0"), ("b", "1.0.0"), ("c", "1.0.0")]);
    old.packages[0].dependencies = vec!["b".into()];
    let kept = without(&old, &["a".into()], false).unwrap();
    assert_eq!(kept.packages.len(), 2);
    let kept = without(&old, &["a".into()], true).unwrap();
    assert_eq!(kept.packages.len(), 1);
    assert!(without(&old, &["zzz".into()], false).is_err());
}

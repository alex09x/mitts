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

const DEP: &str = "dep@0.1.0::lib:dep";
const BIN: &str = "app@0.1.0::bin:app";

fn unit(key: &str, features: &[&str], deps: &[&str]) -> UnitInputs {
    UnitInputs {
        key: key.to_string(),
        features: features.iter().map(|s| s.to_string()).collect(),
        flags: vec!["OPT_LEVEL=0".to_string()],
        sources: BTreeMap::from([("src/lib.rs".to_string(), "aa".to_string())]),
        dependencies: deps.iter().map(|s| s.to_string()).collect(),
    }
}

fn snapshot(units: Vec<(&str, UnitInputs)>) -> KeySnapshot {
    KeySnapshot {
        toolchain: "rustc 1.98.0".to_string(),
        target: "x86_64-unknown-linux-gnu".to_string(),
        profile: "debug".to_string(),
        units: units.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
    }
}

fn change<'a>(c: &'a Comparison, id: &str) -> &'a UnitChange {
    c.units.iter().find(|u| u.unit == id).unwrap()
}

#[test]
fn a_feature_change_names_the_feature_and_the_dependent_unit_names_the_dependency() {
    let old = snapshot(vec![
        (DEP, unit("k1", &[], &[])),
        (BIN, unit("b1", &["web"], &[DEP])),
    ]);
    let new = snapshot(vec![
        (DEP, unit("k2", &["preserve_order"], &[])),
        (BIN, unit("b2", &["web", "preserve_order"], &[DEP])),
    ]);
    let c = compare(&old, &new);
    assert!(c.plan.is_empty());
    let dep = change(&c, DEP);
    assert_eq!(dep.status, "changed");
    assert_eq!(dep.reasons, ["features added: preserve_order"]);
    let bin = change(&c, BIN);
    let rekeyed = format!("dependencies with a new key: {DEP}");
    assert_eq!(
        bin.reasons,
        ["features added: preserve_order", rekeyed.as_str()]
    );
}

#[test]
fn equal_keys_are_same_and_carry_no_reasons() {
    let old = snapshot(vec![(DEP, unit("k1", &[], &[]))]);
    let c = compare(&old, &old.clone());
    assert_eq!(change(&c, DEP).status, "same");
    assert!(change(&c, DEP).reasons.is_empty());
}

#[test]
fn units_only_on_one_side_are_added_or_removed() {
    let old = snapshot(vec![(DEP, unit("k1", &[], &[]))]);
    let new = snapshot(vec![(BIN, unit("b1", &[], &[]))]);
    let c = compare(&old, &new);
    assert_eq!(change(&c, DEP).status, "removed");
    assert_eq!(change(&c, BIN).status, "added");
}

#[test]
fn flags_sources_and_plan_differences_are_reported() {
    let old = snapshot(vec![(DEP, unit("k1", &[], &[]))]);
    let mut edited = unit("k2", &[], &[]);
    edited.flags = vec!["OPT_LEVEL=3".to_string()];
    edited
        .sources
        .insert("src/lib.rs".to_string(), "bb".to_string());
    edited
        .sources
        .insert("src/new.rs".to_string(), "cc".to_string());
    let mut new = snapshot(vec![(DEP, edited)]);
    new.profile = "release".to_string();
    let c = compare(&old, &new);
    assert_eq!(c.plan, ["profile: debug -> release"]);
    assert_eq!(
        change(&c, DEP).reasons,
        [
            "key flags added: OPT_LEVEL=3",
            "key flags removed: OPT_LEVEL=0",
            "sources changed: src/lib.rs",
            "sources added: src/new.rs"
        ]
    );
}

#[test]
fn a_changed_key_with_no_listed_difference_says_so() {
    let old = snapshot(vec![(DEP, unit("k1", &[], &[]))]);
    let new = snapshot(vec![(DEP, unit("k2", &[], &[]))]);
    assert_eq!(
        change(&compare(&old, &new), DEP).reasons,
        ["an input outside this snapshot changed"]
    );
}

#[test]
fn long_lists_are_cut_after_five() {
    let many: Vec<String> = (0..7).map(|i| format!("f{i}")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(listed(&refs), "f0, f1, f2, f3, f4 and 2 more");
}

#[test]
fn a_snapshot_round_trips_through_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snap.json");
    let snap = snapshot(vec![(DEP, unit("k1", &["a"], &[]))]);
    snap.write(&path).unwrap();
    assert_eq!(KeySnapshot::read(&path).unwrap(), snap);
    std::fs::write(&path, "{\"other\": 1}").unwrap();
    let err = KeySnapshot::read(&path).unwrap_err().to_string();
    assert!(err.contains("not a snapshot"), "{err}");
}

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

const K1: &str = "0123456789abcdef";
const K2: &str = "fedcba9876543210";
const K3: &str = "00000000ffffffff";

fn files(dir: &Path, names: &[String]) {
    fs::create_dir_all(dir).unwrap();
    for name in names {
        fs::write(dir.join(name), name).unwrap();
    }
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn names_are_versions_of_one_file_when_only_the_key_differs() {
    assert_eq!(
        versioned_stem(&format!("librand-{K1}.rlib")),
        Some(format!("librand-{K1}").as_str())
    );
    assert_eq!(
        versioned_stem(&format!("app-{K1}.app.4f1b2c9d8e7a6b5c-cgu.0.rcgu.o")),
        Some(format!("app-{K1}").as_str())
    );
    assert_eq!(versioned_stem("app"), None);
    assert_eq!(versioned_stem("libmy-crate.rlib"), None);
    assert_eq!(versioned_stem(&format!("-{K1}")), None);
    assert_eq!(head(&format!("librand-{K1}")), "librand");
}

#[test]
fn outputs_are_placed_in_deps_and_examples_of_their_profile() {
    let target = Path::new("/w/target");
    assert_eq!(
        versioned_dir_and_name(&target.join(format!("debug/deps/app-{K1}.dSYM/Contents/x"))),
        Some((target.join("debug/deps"), format!("app-{K1}.dSYM")))
    );
    assert_eq!(
        versioned_dir_and_name(&target.join(format!("debug/examples/ex-{K1}"))),
        Some((target.join("debug/examples"), format!("ex-{K1}")))
    );
    assert_eq!(versioned_dir_and_name(&target.join("debug/app")), None);
}

#[test]
fn a_build_removes_the_other_versions_of_what_it_used() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    files(
        &deps,
        &[
            format!("librand-{K1}.rlib"),
            format!("librand-{K1}.rmeta"),
            format!("librand-{K1}.d"),
            format!("librand-{K2}.rlib"),
            format!("librand-{K2}.rmeta"),
            // A crate this build did not use: stays whatever its versions.
            format!("libother-{K1}.rlib"),
            format!("libother-{K2}.rlib"),
            // Not a versioned name.
            "libplain.rlib".to_string(),
        ],
    );
    fs::create_dir_all(deps.join(format!("librand-{K1}.dSYM/Contents"))).unwrap();
    fs::write(deps.join(format!("librand-{K1}.dSYM/Contents/x")), "x").unwrap();

    let used = names(&[
        &format!("librand-{K2}.rlib"),
        &format!("librand-{K2}.rmeta"),
    ]);
    assert!(prune_dir(&deps, &used) > 0);

    for (name, stays) in [
        (format!("librand-{K1}.rlib"), false),
        (format!("librand-{K1}.rmeta"), false),
        (format!("librand-{K1}.d"), false),
        (format!("librand-{K1}.dSYM"), false),
        (format!("librand-{K2}.rlib"), true),
        (format!("librand-{K2}.rmeta"), true),
        (format!("libother-{K1}.rlib"), true),
        (format!("libother-{K2}.rlib"), true),
        ("libplain.rlib".to_string(), true),
    ] {
        assert_eq!(deps.join(&name).exists(), stays, "{name}");
    }
}

#[test]
fn only_the_last_builds_version_stays_whatever_command_made_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    files(
        &deps,
        &[
            format!("libapp-{K1}.rmeta"),
            format!("libapp-{K2}.rlib"),
            format!("libapp-{K3}.rlib"),
            format!("libapp-{K3}.rmeta"),
        ],
    );
    // `mitts check` left K1, an older build K2; `mitts build` now uses K3.
    let used = names(&[&format!("libapp-{K3}.rlib"), &format!("libapp-{K3}.rmeta")]);
    prune_dir(&deps, &used);

    assert!(!deps.join(format!("libapp-{K1}.rmeta")).exists(), "check's");
    assert!(!deps.join(format!("libapp-{K2}.rlib")).exists(), "older");
    assert!(
        deps.join(format!("libapp-{K3}.rlib")).exists(),
        "this build's"
    );
}

#[test]
fn versions_one_build_uses_side_by_side_all_stay() {
    // A crate built for the host and for the target, or two semver versions of it.
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    files(
        &deps,
        &[format!("librand-{K1}.rlib"), format!("librand-{K2}.rlib")],
    );
    let used = names(&[&format!("librand-{K1}.rlib"), &format!("librand-{K2}.rlib")]);
    assert_eq!(prune_dir(&deps, &used), 0);
    assert!(deps.join(format!("librand-{K1}.rlib")).exists());
    assert!(deps.join(format!("librand-{K2}.rlib")).exists());
}

#[test]
fn what_cargo_built_into_the_same_target_stays() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    files(
        &deps,
        &[format!("librand-{K1}.rlib"), format!("librand-{K2}.rlib")],
    );
    fs::create_dir_all(dir.path().join(format!("debug/.fingerprint/rand-{K1}"))).unwrap();
    let used = names(&[&format!("librand-{K2}.rlib")]);
    prune_dir(&deps, &used);
    assert!(deps.join(format!("librand-{K1}.rlib")).exists());
}

#[test]
fn nothing_is_removed_while_another_process_holds_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let deps = super::super::split_debuginfo::deps_dir(&target, false);
    files(
        &deps,
        &[format!("libx-{K1}.rlib"), format!("libx-{K2}.rlib")],
    );
    let out = |name: String| CachedOutput {
        relative_path: PathBuf::from(name),
        cas_hash: String::new(),
        file_size: 0,
        executable: false,
    };

    // Another process (a second open of the lock file) holds the target.
    let other = FileLock::acquire_shared(&target.join(RUN_LOCK)).unwrap();
    hold(&target);
    note(&target, false, &[out(format!("libx-{K2}.rlib"))]);
    assert_eq!(prune_after_build(&target, false), 0);
    assert!(
        deps.join(format!("libx-{K1}.rlib")).exists(),
        "kept while held"
    );

    // Once it is gone, the next build removes the old version.
    drop(other);
    note(&target, false, &[out(format!("libx-{K2}.rlib"))]);
    assert!(prune_after_build(&target, false) > 0);
    assert!(!deps.join(format!("libx-{K1}.rlib")).exists());
    assert!(deps.join(format!("libx-{K2}.rlib")).exists());
    release_all();
}

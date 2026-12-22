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

/// rustc 1.9x names the objects it keeps on macOS `app.<codegen unit>.<session>.rcgu.o`,
/// with no key: one compile's objects share the session, another compile has another one.
#[test]
fn keyless_object_files_are_versions_by_their_compile() {
    assert_eq!(
        version_of("fd.4v2gc00jmohdf9r4kuexm9kcm.0creu2y.rcgu.o"),
        Some(("fd.rcgu".to_string(), "0creu2y".to_string()))
    );
    assert_eq!(
        version_of(&format!("librand-{K1}.rlib")),
        Some(("librand".to_string(), K1.to_string()))
    );
    assert_eq!(version_of("fd.rcgu.o"), None);
    assert_eq!(version_of("notes.txt"), None);

    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    let old = ["fd.aaa.s1.rcgu.o", "fd.bbb.s1.rcgu.o"];
    let new = ["fd.ccc.s2.rcgu.o", "fd.ddd.s2.rcgu.o"];
    let other = ["other.eee.s1.rcgu.o", "other.fff.s0.rcgu.o"];
    let all: Vec<String> = old
        .iter()
        .chain(&new)
        .chain(&other)
        .map(|s| s.to_string())
        .collect();
    files(&deps, &all);

    assert!(prune_dir(&deps, &names(&new)) > 0);
    for name in old {
        assert!(!deps.join(name).exists(), "{name}");
    }
    for name in new.iter().chain(&other) {
        assert!(deps.join(name).exists(), "{name}");
    }
}

/// A library's objects carry the library's key, which stays the same from edit to edit: the
/// key did not tell the versions apart, and every edit left a full set of objects behind
/// (1.8 GB in one macOS checkout).
#[test]
fn objects_with_a_key_are_versions_by_their_compile_too() {
    assert_eq!(
        version_of(&format!("app-{K1}.aaa.s1.rcgu.o")),
        Some(("app-.rcgu".to_string(), format!("{K1}.s1")))
    );
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    let old = [
        format!("app-{K1}.aaa.s1.rcgu.o"),
        format!("app-{K1}.bbb.s1.rcgu.dwo"),
        // Without incremental compilation the key changes instead.
        format!("app-{K2}.aaa.s0.rcgu.o"),
    ];
    let new = [
        format!("app-{K1}.aaa.s2.rcgu.o"),
        format!("app-{K1}.bbb.s2.rcgu.dwo"),
    ];
    let others = [
        // The program `app`, which this build did not use, and the library's other files.
        "app.ccc.s1.rcgu.o".to_string(),
        format!("libapp-{K1}.rlib"),
    ];
    let all: Vec<String> = old.iter().chain(&new).chain(&others).cloned().collect();
    files(&deps, &all);
    let kept = deps.join(format!("app-{K1}.aaa.saved.rcgu.o"));
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join("notes"), "x").unwrap();

    let used: BTreeSet<String> = new.iter().cloned().collect();
    assert!(prune_dir(&deps, &used) > 0);
    assert!(kept.join("notes").exists(), "a directory is not an object");
    for name in &old {
        assert!(!deps.join(name).exists(), "{name}");
    }
    for name in new.iter().chain(&others) {
        assert!(deps.join(name).exists(), "{name}");
    }

    // Cargo's library objects have a key of their own and stay.
    files(&deps, &[format!("app-{K3}.aaa.s1.rcgu.o")]);
    fs::create_dir_all(dir.path().join(format!("debug/.fingerprint/app-{K3}"))).unwrap();
    prune_dir(&deps, &used);
    assert!(deps.join(format!("app-{K3}.aaa.s1.rcgu.o")).exists());
}

/// What a version before 0.6.9 left of a program's unit tests goes once they are built again.
#[test]
fn files_of_the_crate_app_bin_test_are_old_versions_of_the_programs_tests() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    let old = ["app_bin_test.aaa.s1.rcgu.o", "app_bin_test.pdb"].map(str::to_string);
    let new = [
        format!("app-bintest-{K1}.aaa.s2.rcgu.o"),
        format!("app-bintest-{K1}.pdb"),
    ];
    // The program's own, another program's tests, and an integration test's.
    let others = [
        "app.aaa.s1.rcgu.o",
        "app.pdb",
        "tool_bin_test.aaa.s1.rcgu.o",
        "tool_bin_test.pdb",
        "it.pdb",
    ]
    .map(str::to_string);
    let all: Vec<String> = old.iter().chain(&new).chain(&others).cloned().collect();
    files(&deps, &all);

    prune_dir(&deps, &new.iter().cloned().collect());
    for name in &old {
        assert!(!deps.join(name).exists(), "{name}");
    }
    for name in new.iter().chain(&others) {
        assert!(deps.join(name).exists(), "{name}");
    }
}

/// Cargo's objects in the same target carry no key either: a crate Cargo built there keeps
/// all of them.
#[test]
fn objects_of_a_crate_cargo_built_in_the_target_stay() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("debug/deps");
    files(
        &deps,
        &[
            "my_app.a.s1.rcgu.o".to_string(),
            "my_app.b.s2.rcgu.o".to_string(),
        ],
    );
    fs::create_dir_all(dir.path().join(format!("debug/.fingerprint/my-app-{K3}"))).unwrap();

    prune_dir(&deps, &names(&["my_app.b.s2.rcgu.o"]));
    assert!(deps.join("my_app.a.s1.rcgu.o").exists());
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

fn out(name: String) -> CachedOutput {
    CachedOutput {
        relative_path: PathBuf::from(name),
        cas_hash: String::new(),
        file_size: 0,
        executable: false,
    }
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

    // Another process (a second open of the lock file) holds the target.
    let other = FileLock::acquire_shared(&target.join(RUN_LOCK)).unwrap();
    let build = begin(&target, false);
    note(&target, false, &[out(format!("libx-{K2}.rlib"))]);
    assert_eq!(build.end(false), 0);
    assert!(
        deps.join(format!("libx-{K1}.rlib")).exists(),
        "kept while held"
    );

    // Once it is gone, the next build removes the old version.
    drop(other);
    let build = begin(&target, false);
    note(&target, false, &[out(format!("libx-{K2}.rlib"))]);
    assert!(build.end(false) > 0);
    assert!(!deps.join(format!("libx-{K1}.rlib")).exists());
    assert!(deps.join(format!("libx-{K2}.rlib")).exists());
}

#[test]
fn builds_of_one_process_leave_each_others_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let deps = super::super::split_debuginfo::deps_dir(&target, false);
    files(
        &deps,
        &[
            format!("app-{K1}.rmeta"),
            format!("app-{K2}"),
            format!("app-{K3}"),
        ],
    );
    // Two builds run at once in one process: `check` uses K1, `test` uses K2 (and runs it
    // after its build). K3 is an older test executable.
    let check = begin(&target, false);
    let test = begin(&target, false);
    note(&target, false, &[out(format!("app-{K1}.rmeta"))]);
    assert_eq!(check.end(false), 0, "the test build is still running");
    note(&target, false, &[out(format!("app-{K2}"))]);
    test.end(false);

    assert!(deps.join(format!("app-{K1}.rmeta")).exists(), "check's");
    assert!(
        deps.join(format!("app-{K2}")).exists(),
        "the test executable"
    );
    assert!(!deps.join(format!("app-{K3}")).exists(), "the older one");
}

#[test]
fn a_build_that_fails_early_does_not_keep_the_next_from_cleaning() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let deps = super::super::split_debuginfo::deps_dir(&target, false);
    files(
        &deps,
        &[format!("liby-{K1}.rlib"), format!("liby-{K2}.rlib")],
    );
    drop(begin(&target, false));
    let build = begin(&target, false);
    note(&target, false, &[out(format!("liby-{K2}.rlib"))]);
    assert!(build.end(false) > 0);
    assert!(!deps.join(format!("liby-{K1}.rlib")).exists());
}

/// Whether another process could take the target alone now.
fn free(target: &Path) -> bool {
    FileLock::try_acquire_exclusive(&target.join(RUN_LOCK))
        .unwrap()
        .is_some()
}

#[test]
fn the_hold_lasts_through_the_tests_and_no_longer() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    fs::create_dir_all(&target).unwrap();

    let build = begin(&target, false);
    assert!(!free(&target), "held while building");
    build.end(false);
    assert!(free(&target), "a plain build lets go when it ends");

    let test = begin(&target, false);
    test.end(true);
    let tests_run = TestRun::of(&target);
    assert!(!free(&target), "held while the test executables run");
    drop(tests_run);
    assert!(free(&target), "and let go after them");
    // Nothing of this process stays open in the target (Windows could not remove it).
    fs::remove_dir_all(&target).unwrap();
}

#[test]
fn a_test_build_cleans_after_its_executables_have_run_not_before() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let deps = super::super::split_debuginfo::deps_dir(&target, false);
    files(&deps, &[format!("t-{K1}"), format!("t-{K2}")]);
    let test = begin(&target, false);
    note(&target, false, &[out(format!("t-{K2}"))]);
    // Cleaning now would mean letting go of the target first, and another process could
    // remove this build's executable before it runs.
    assert_eq!(test.end(true), 0);
    assert!(
        !free(&target),
        "held from the build to the tests without a break"
    );
    assert!(deps.join(format!("t-{K1}")).exists());

    assert!(release(&target) > 0, "cleans once the tests have run");
    assert!(!deps.join(format!("t-{K1}")).exists());
    assert!(deps.join(format!("t-{K2}")).exists());
    assert!(free(&target));
}

#[cfg(unix)]
#[test]
fn a_deps_linked_into_another_target_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a");
    let other_deps = super::super::split_debuginfo::deps_dir(&dir.path().join("b"), false);
    files(
        &other_deps,
        &[format!("libx-{K1}.rlib"), format!("libx-{K2}.rlib")],
    );
    let deps = super::super::split_debuginfo::deps_dir(&target, false);
    fs::create_dir_all(deps.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&other_deps, &deps).unwrap();

    let build = begin(&target, false);
    note(&target, false, &[out(format!("libx-{K2}.rlib"))]);
    assert_eq!(build.end(false), 0);
    assert!(
        other_deps.join(format!("libx-{K1}.rlib")).exists(),
        "the other target's, cleaned under its own lock"
    );
}

#[cfg(unix)]
#[test]
fn a_target_that_is_itself_a_link_is_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    let target = dir.path().join("link");
    let deps = super::super::split_debuginfo::deps_dir(&real, false);
    files(
        &deps,
        &[format!("libz-{K1}.rlib"), format!("libz-{K2}.rlib")],
    );
    std::os::unix::fs::symlink(&real, &target).unwrap();

    let build = begin(&target, false);
    note(&target, false, &[out(format!("libz-{K2}.rlib"))]);
    assert!(build.end(false) > 0);
    assert!(!deps.join(format!("libz-{K1}.rlib")).exists());
    assert!(deps.join(format!("libz-{K2}.rlib")).exists());
}

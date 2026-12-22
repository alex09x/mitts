// Mitts Build — incremental artifact publication
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;
use std::os::unix::fs::MetadataExt;

fn library(cas: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = cas.join("artifacts");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    let mut mode = path.metadata().unwrap().permissions();
    mode.set_readonly(true);
    std::fs::set_permissions(&path, mode).unwrap();
    path
}

#[test]
fn stable_rlib_never_borrows_another_targets_store() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let cas = target.join("debug/.mitts-store/cas");
    let other = temp.path().join("other/target/debug/.mitts-store/cas");
    let unit = PlannedCompilationUnit::default();
    let stage = stable_staging_dir(&cas, &target, &unit, "app", false, BuildMode::Build).unwrap();
    let guard = StableStageRelease(stage.clone());
    let dep = library(&other, "libapp.rlib", b"other");
    assert!(stable_rlib(&stage, &dep, 0).is_none());
    // The unit's session has one user at a time, whichever store the stage is in.
    drop(guard);
    let shared = temp.path().join("shared/cas");
    let shared_stage =
        stable_staging_dir(&shared, &target, &unit, "app", false, BuildMode::Build).unwrap();
    let _shared_guard = StableStageRelease(shared_stage.clone());
    let own = library(&cas, "libapp.rlib", b"local");
    assert!(stable_rlib(&shared_stage, &own, 0).is_none());
    assert!(!shared_stage.join("mitts-extern").exists());
}

#[test]
fn stable_rlib_survives_contention_and_replaces_abandoned_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let cas = target.join("debug/.mitts-store/cas");
    let unit = PlannedCompilationUnit::default();
    let stage = || stable_staging_dir(&cas, &target, &unit, "app", false, BuildMode::Build);
    let first = library(&cas, "libapp-first.rlib", b"one");
    let second = library(&cas, "libapp-second.rlib", b"two");
    let dir = stage().unwrap();
    let guard = StableStageRelease(dir.clone());
    let old = stable_rlib(&dir, &first, 7).unwrap();
    assert_eq!(
        old.metadata().unwrap().ino(),
        first.metadata().unwrap().ino()
    );
    assert!(stage().is_none());
    assert!(stable_rlib(&dir, &second, 7).is_none());
    assert_eq!(std::fs::read(&old).unwrap(), b"one");
    drop(guard);
    assert!(stable_rlib(&dir, &second, 1).is_none());
    let next = stage().unwrap();
    let _guard = StableStageRelease(next.clone());
    let current = stable_rlib(&next, &second, 7).unwrap();
    assert_eq!(old, current);
    assert_eq!(
        current.metadata().unwrap().ino(),
        second.metadata().unwrap().ino()
    );
    assert_eq!(std::fs::read(&current).unwrap(), b"two");
    assert_eq!(std::fs::read(&first).unwrap(), b"one");
    let writable = cas.join("artifacts/libwritable.rlib");
    std::fs::write(&writable, b"mutable").unwrap();
    assert!(stable_rlib(&next, &writable, 8).is_none());
}

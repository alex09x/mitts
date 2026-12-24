/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A build that changes nothing leaves the split debug-info files in `target/` alone. They were
//! removed and placed again on every run: 6000 objects and 2 s for a workspace of 100 test
//! executables on macOS. A file someone changed or removed is still put back. (On macOS the
//! objects now stay where they are linked, one directory for each program.)

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
#[cfg(not(target_os = "macos"))]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn debug_objects(deps: &Path) -> BTreeMap<PathBuf, (u64, u64)> {
    // A compile that is not incremental goes into the other one of the first two.
    let of_programs = [".mitts-objects", ".mitts-objects-1"].map(|dir| deps.with_file_name(dir));
    let of_programs = of_programs.iter().flat_map(fs::read_dir);
    let of_programs = of_programs.flatten().flatten();
    let mut dirs: Vec<PathBuf> = of_programs.map(|entry| entry.path()).collect();
    dirs.push(deps.to_path_buf());
    dirs.iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "o" || e == "dwo"))
        .map(|path| {
            let meta = fs::metadata(&path).unwrap();
            (path, (meta.ino(), meta.len()))
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
#[test]
fn an_unchanged_build_leaves_debug_files_in_place_and_repairs_damaged_ones() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [profile.dev]\ndebug = 1\nsplit-debuginfo = \"unpacked\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "#[test]\nfn t() { assert_eq!(1 + 1, 2) }\n",
    )
    .unwrap();
    // Two commands, so that the second is no fast-lock hit and restores every unit.
    let run_with = |args: &[&str], verify: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&root)
            .env("MITTS_VERIFY_RESTORE", verify)
            .env("MITTS_STORE_HARDLINKS", "1")
            .args(args)
            .args(["--offline", "--cache-dir"])
            .arg(temp.path().join("cache"))
            .env_remove("MITTS_CACHE_DIR")
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}\n{text}");
    };
    let run = |args: &[&str]| run_with(args, "0");
    let deps = root.join("target/debug/deps");
    run(&["test", "--no-run"]);
    let first = debug_objects(&deps);
    assert!(
        !first.is_empty(),
        "the profile asks for unpacked debug info"
    );
    run(&["test", "--no-run"]);
    assert_eq!(
        debug_objects(&deps),
        first,
        "nothing changed: the same files"
    );

    let mut files = first.keys();
    let gone = files.next().unwrap();
    fs::remove_file(gone).unwrap();
    let damaged = files.next();
    if let Some(damaged) = damaged {
        fs::remove_file(damaged).unwrap();
        fs::write(damaged, "not an object").unwrap();
    }
    run(&["test", "--no-run"]);
    let sizes = |files: &BTreeMap<PathBuf, (u64, u64)>| -> BTreeMap<PathBuf, u64> {
        files
            .iter()
            .map(|(p, (_, len))| (p.clone(), *len))
            .collect()
    };
    assert_eq!(sizes(&debug_objects(&deps)), sizes(&first), "both are back");

    // The file is a hard link to the store's object: a byte changed in place is changed in both,
    // and only the check of the content that `MITTS_VERIFY_RESTORE=1` asks for can tell.
    let mut bytes = fs::read(gone).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::set_permissions(gone, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(gone, &bytes).unwrap();
    fs::set_permissions(gone, fs::Permissions::from_mode(0o444)).unwrap();
    run_with(&["test", "--no-run"], "1");
    // The unit is compiled again, and rustc may give the new file another name.
    assert_ne!(fs::read(gone).ok(), Some(bytes), "the damaged file is gone");
}

/// Objects are named after a key that an edit does not change (a library's, unit tests') or
/// after the crate alone (a program's), and `target/` kept those of every compile. The unit
/// tests have the crate name of what they test, so the four must also not take each other's
/// for their own older ones.
#[test]
fn an_edit_leaves_the_objects_of_each_targets_last_compile_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nname = \"kit\"\n\n\
         [profile.dev]\ndebug = 1\nsplit-debuginfo = \"unpacked\"\n",
    )
    .unwrap();
    let test = "#[test]\nfn t() { assert!(std::env::args().count() > 0) }\n";
    fs::write(
        root.join("src/main.rs"),
        format!("fn main() {{ kit::f() }}\n{test}"),
    )
    .unwrap();
    for edit in 0..3 {
        fs::write(
            root.join("src/lib.rs"),
            format!("pub fn f() {{ println!(\"{edit}\") }}\n{test}"),
        )
        .unwrap();
        for command in [&["build"][..], &["test", "--no-run"]] {
            let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
                .current_dir(&root)
                .args(command)
                .args(["--offline", "--cache-dir"])
                .arg(temp.path().join("cache"))
                .env_remove("MITTS_CACHE_DIR")
                .env_remove("RUSTFLAGS")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{text}");
        }
        // `kit-<key>.<codegen unit>.<compile>.rcgu.o`, `app.<codegen unit>.<compile>.rcgu.o`.
        let mut compiles: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for path in debug_objects(&root.join("target/debug/deps")).into_keys() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let parts: Vec<&str> = name.split('.').collect();
            let target = match parts[0].rsplit_once('-') {
                Some((target, key)) if key.len() == 16 => target,
                _ => parts[0],
            };
            let seen = compiles.entry(target.to_string()).or_default();
            if !seen.contains(&parts[2].to_string()) {
                seen.push(parts[2].to_string());
            }
        }
        // A library has its objects inside on macOS.
        let mut expected = vec!["app", "app-bintest", "kit", "kit-libtest"];
        expected.retain(|target| !(cfg!(target_os = "macos") && *target == "kit"));
        assert_eq!(
            compiles.keys().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "edit {edit}: {compiles:?}"
        );
        assert!(
            compiles.values().all(|c| c.len() == 1),
            "edit {edit}: {compiles:?}"
        );
    }
}

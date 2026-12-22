/*
 * Mitts Build — profile `incremental` reaches rustc for workspace units (issue 97)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn build(root: &Path, temp: &Path, extra: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.current_dir(root)
        .arg("build")
        .args(extra)
        .arg("--offline")
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .arg("--target-dir")
        .arg(temp.join("target"))
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_PROFILE_DEV_DEBUG")
        .env_remove("CARGO_INCREMENTAL")
        .env_remove("CARGO_PROFILE_DEV_INCREMENTAL");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "mitts build {extra:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// Session directories rustc created for `crate_name` (`<crate>-<stable crate id>`).
fn sessions(incr: &Path, crate_name: &str) -> Vec<PathBuf> {
    let prefix = format!("{crate_name}-");
    let mut found: Vec<PathBuf> = std::fs::read_dir(incr)
        .map(|rd| {
            rd.flatten()
                .flat_map(|unit| std::fs::read_dir(unit.path()).into_iter().flatten())
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with(&prefix))
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

fn workspace(root: &Path, dev_profile: &str) {
    write(
        root,
        "Cargo.toml",
        &format!("[workspace]\nresolver='2'\nmembers=['core']\n{dev_profile}"),
    );
    write(
        root,
        "core/Cargo.toml",
        "[package]\nname='core_lib'\nversion='0.1.0'\nedition='2021'\n",
    );
    write(root, "core/src/lib.rs", "pub fn v() -> u32 { 1 }\n");
}

#[test]
#[cfg(target_os = "linux")]
fn executable_reuses_codegen_but_links_current_dependency() {
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "");
    write(
        &root,
        "core/src/main.rs",
        "fn main(){println!(\"{}\",core_lib::v());}",
    );
    let run = |value: &str| {
        let output = build(
            &root,
            temp.path(),
            &["-vv"],
            &[("MITTS_SHARE_WORKSPACE_CRATES", "0")],
        );
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(log.contains("--crate-type bin"), "{log}");
        let out = Command::new(temp.path().join("target/debug/core_lib"))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), value);
    };
    run("1");
    // rustc may prune the previous generation before returning from the next
    // build. Keep its objects open so a new file cannot recycle an old inode.
    let incr = temp.path().join("target/debug/mitts-incremental");
    let objects = |generation: &Path| {
        std::fs::read_dir(generation)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "o"))
            .map(|p| std::fs::File::open(p).unwrap())
            .collect::<Vec<_>>()
    };
    let generations = |session: &Path| {
        std::fs::read_dir(session)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_dir())
            .collect::<Vec<_>>()
    };
    let before = sessions(&incr, "core_lib")
        .into_iter()
        .map(|dir| {
            let first = generations(&dir);
            assert_eq!(first.len(), 1);
            let files = objects(&first[0]);
            (dir, first, files)
        })
        .collect::<Vec<_>>();
    assert_eq!(before.len(), 2);
    write(
        &root,
        "core/src/lib.rs",
        "pub fn v() -> u32 { 1 }\nconst _: () = ();\n",
    );
    run("1");
    for (dir, first, files) in before {
        let identity = |f: &std::fs::File| {
            let m = f.metadata().unwrap();
            (m.dev(), m.ino())
        };
        let reused = generations(&dir)
            .into_iter()
            .filter(|p| !first.contains(p))
            .flat_map(|p| objects(&p))
            .any(|new| files.iter().any(|old| identity(old) == identity(&new)));
        assert!(reused, "no codegen reuse in {}", dir.display());
    }
    write(&root, "core/src/lib.rs", "pub fn v() -> u32 { 2 }\n");
    run("2");
}

#[test]
fn dev_build_of_a_workspace_crate_is_incremental_and_reuses_its_session_after_an_edit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "");
    let incr = temp.path().join("target/debug/mitts-incremental");

    build(&root, temp.path(), &[], &[]);
    let first = sessions(&incr, "core_lib");
    assert_eq!(
        first.len(),
        1,
        "one incremental session after a dev build: {first:?}"
    );

    // An edit is a cache miss; rustc must find the same session, not open a second one.
    write(&root, "core/src/lib.rs", "pub fn v() -> u32 { 2 }\n");
    build(&root, temp.path(), &[], &[]);
    assert_eq!(
        sessions(&incr, "core_lib"),
        first,
        "the edit must reuse the crate's session (stable -C metadata)"
    );

    // A release build stays non-incremental, as in Cargo.
    build(&root, temp.path(), &["--release"], &[]);
    assert!(
        sessions(
            &temp.path().join("target/release/mitts-incremental"),
            "core_lib"
        )
        .is_empty(),
        "release profile must not be incremental"
    );
}

/// A version bump must reuse the crate's session, not leave the old one behind: a project
/// that bumps its version on every PR grew `mitts-incremental` by about 1 GB per version.
#[test]
fn a_version_bump_reuses_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "");
    let incr = temp.path().join("target/debug/mitts-incremental");
    build(&root, temp.path(), &[], &[]);
    let first = sessions(&incr, "core_lib");
    assert_eq!(first.len(), 1, "{first:?}");

    for version in ["0.1.1", "0.2.0"] {
        write(
            &root,
            "core/Cargo.toml",
            &format!("[package]\nname='core_lib'\nversion='{version}'\nedition='2021'\n"),
        );
        build(&root, temp.path(), &[], &[]);
        assert_eq!(
            sessions(&incr, "core_lib"),
            first,
            "version {version} must reuse the session"
        );
    }
}

/// rustc drops a session whose tracked command line changed. The staging directory and a
/// rerun build script's `OUT_DIR` both reach `--remap-path-prefix`, so both must keep the
/// same path from one edit to the next. `-Zincremental-info` (via RUSTC_BOOTSTRAP) makes
/// rustc say when it throws the cache away.
#[test]
fn rustc_reuses_the_session_of_a_crate_with_a_rerun_build_script() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nresolver='2'\nmembers=['gen']\n",
    );
    write(
        &root,
        "gen/Cargo.toml",
        "[package]\nname='gen_lib'\nversion='0.1.0'\nedition='2021'\nbuild='build.rs'\n",
    );
    // No rerun-if-changed: the script reruns after every edit of the package.
    write(
        &root,
        "gen/build.rs",
        "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
         std::fs::write(format!(\"{out}/gen.rs\"), \"pub const GEN: u32 = 7;\").unwrap();\n}\n",
    );
    let lib = |n: u32| {
        format!(
            "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\npub fn v() -> u32 {{ GEN + {n} }}\n"
        )
    };
    let env = [
        ("RUSTC_BOOTSTRAP", "1"),
        ("RUSTFLAGS", "-Zincremental-info"),
    ];
    let mut dropped = Vec::new();
    for n in 0..3 {
        write(&root, "gen/src/lib.rs", &lib(n));
        let out = build(&root, temp.path(), &[], &env);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if n > 0 && stderr.contains("ignoring cache because of differing commandline") {
            dropped.push(n);
        }
    }
    assert!(
        dropped.is_empty(),
        "rustc discarded the incremental session after edits {dropped:?}"
    );
}

#[test]
fn incremental_can_be_turned_off_by_profile_and_by_cargo_incremental() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "[profile.dev]\nincremental=false\n");
    build(&root, temp.path(), &[], &[]);
    assert!(sessions(
        &temp.path().join("target/debug/mitts-incremental"),
        "core_lib"
    )
    .is_empty());

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "");
    build(&root, temp.path(), &[], &[("CARGO_INCREMENTAL", "0")]);
    assert!(sessions(
        &temp.path().join("target/debug/mitts-incremental"),
        "core_lib"
    )
    .is_empty());

    // And on for a release profile that asks for it.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "[profile.release]\nincremental=true\n");
    build(&root, temp.path(), &["--release"], &[]);
    assert_eq!(
        sessions(
            &temp.path().join("target/release/mitts-incremental"),
            "core_lib"
        )
        .len(),
        1
    );
}

fn mitts(root: &Path, temp: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(root)
        .args(args)
        .args(if args[0] == "clean" {
            &[][..]
        } else {
            &["--offline"][..]
        })
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .arg("--target-dir")
        .arg(temp.join("target"))
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_INCREMENTAL")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mitts {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn editing_only_the_bin_preserves_the_same_named_library_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n",
    );
    write(&root, "src/lib.rs", "pub fn value() -> u32 { 42 }");
    write(&root, "src/main.rs", "fn main() { demo::value(); }");
    let incr = temp.path().join("target/debug/mitts-incremental");
    build(&root, temp.path(), &[], &[]);
    let both = sessions(&incr, "demo");
    assert_eq!(both.len(), 2);
    write(
        &root,
        "src/main.rs",
        "fn main() { println!(\"{}\", demo::value()); }",
    );
    build(&root, temp.path(), &[], &[]);
    assert_eq!(sessions(&incr, "demo"), both);
    write(&root, "src/lib.rs", "pub fn value() -> u32 { 43 }");
    build(&root, temp.path(), &[], &[]);
    let exe = format!("target/debug/demo{}", std::env::consts::EXE_SUFFIX);
    let out = Command::new(temp.path().join(exe)).output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "43");
    build(&root, temp.path(), &[], &[("CARGO_PROFILE_DEV_DEBUG", "2")]);
    let changed = sessions(&incr, "demo");
    assert_eq!(changed.len(), 2);
    assert!(both.iter().all(|path| !changed.contains(path)));
}

/// `check`, `test` and `clippy` after every edit is an agent's usual loop. Each command compiles
/// into a session of its own; in a shared directory each removed the others' as replaced, and
/// all three compiled the crate in full after every edit.
#[test]
fn check_test_and_clippy_in_turn_keep_their_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    workspace(&root, "");
    let incr = temp.path().join("target/debug/mitts-incremental");
    let commands = [&["check"][..], &["test", "--no-run"], &["clippy"]];
    let round = || {
        for args in commands {
            mitts(&root, temp.path(), args);
        }
        sessions(&incr, "core_lib")
    };
    let first = round();
    assert!(first.len() >= commands.len(), "{first:?}");
    write(&root, "core/src/lib.rs", "pub fn v() -> u32 { 2 }\n");
    assert_eq!(round(), first, "an edit must find each command's session");
}

/// A bin's unit-test harness and an integration test both compile as crate `tool`.
/// Each needs its own crate identity, or parallel rustc processes fight over one session.
#[test]
fn targets_sharing_a_crate_name_get_separate_sessions_and_clean_removes_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        "[package]\nname='tool'\nversion='0.1.0'\nedition='2021'\n",
    );
    write(
        &root,
        "src/main.rs",
        "fn main() {}\n#[cfg(test)]\nmod t { #[test] fn a() {} }\n",
    );
    write(&root, "tests/tool.rs", "#[test]\nfn b() {}\n");
    // Cargo's own directory goes with `mitts clean`, as with `cargo clean`.
    write(&temp.path().join("target"), "debug/incremental/keep", "");
    mitts(&root, temp.path(), &["test"]);
    let incr = temp.path().join("target/debug/mitts-incremental");
    let found = sessions(&incr, "tool");
    assert!(
        found.len() >= 2,
        "the bin's unit test and tests/tool.rs need distinct sessions: {found:?}"
    );

    mitts(&root, temp.path(), &["clean"]);
    assert!(
        !incr.exists(),
        "mitts clean must remove Mitts' incremental sessions"
    );
    assert!(!temp.path().join("target").exists());
}

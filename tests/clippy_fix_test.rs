/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts clippy --fix` applies Clippy's machine-applicable suggestions in every target,
//! as `cargo clippy --fix` does (#346).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const LIB: &str = "pub fn one() -> i32 {\n    return 1;\n}\n";
const TEST: &str =
    "fn two() -> i32 {\n    return 2;\n}\n\n#[test]\nfn adds() {\n    assert_eq!(mitts_fix_demo::one() + two(), 3);\n}\n";

fn mitts(dir: &Path, cache: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(dir)
        .env_remove("CARGO_TARGET_DIR")
        .env("MITTS_CACHE_DIR", cache)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    // Windows prints `src\lib.rs`, as Cargo does there.
    String::from_utf8_lossy(&out.stderr).replace('\\', "/")
}

#[test]
fn clippy_fix_applies_suggestions_in_the_library_and_the_tests() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let app = dir.path();
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"mitts-fix-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::write(app.join("src/lib.rs"), LIB).unwrap();
    fs::write(app.join("tests/sum.rs"), TEST).unwrap();

    // Only `--fix` takes the VCS guard options, as in Cargo.
    let out = mitts(app, cache.path(), &["clippy", "--allow-no-vcs"]);
    assert!(!out.status.success(), "{}", stderr(&out));

    let out = mitts(app, cache.path(), &["clippy", "--fix"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no VCS found") && stderr(&out).contains("mitts clippy --fix"),
        "{}",
        stderr(&out)
    );

    // Arguments after `--` reach clippy-driver: an allowed lint is not fixed.
    let out = mitts(
        app,
        cache.path(),
        &[
            "clippy",
            "--fix",
            "--allow-no-vcs",
            "--",
            "-A",
            "clippy::needless_return",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(app.join("src/lib.rs")).unwrap(), LIB);

    // Like `cargo clippy --fix`: the library and binaries by default, not the tests.
    let out = mitts(app, cache.path(), &["clippy", "--fix", "--allow-no-vcs"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("Fixed src/lib.rs (1 fix)"), "{err}");
    assert!(!err.contains("tests/sum.rs"), "{err}");
    assert_eq!(
        fs::read_to_string(app.join("src/lib.rs")).unwrap(),
        "pub fn one() -> i32 {\n    1\n}\n"
    );
    assert_eq!(fs::read_to_string(app.join("tests/sum.rs")).unwrap(), TEST);

    let out = mitts(
        app,
        cache.path(),
        &["clippy", "--fix", "--allow-no-vcs", "--all-targets"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("Fixed tests/sum.rs (1 fix)"),
        "{}",
        stderr(&out)
    );
    assert!(fs::read_to_string(app.join("tests/sum.rs"))
        .unwrap()
        .contains("fn two() -> i32 {\n    2\n}"));

    // `--no-deps` is accepted on its own.
    let out = mitts(app, cache.path(), &["clippy", "--no-deps"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

/// `--fix` works in processes of its own, and they were not told of these options (#421).
#[test]
fn the_other_options_mean_the_same_with_fix() {
    let run = |fix: &[&str]| {
        let temp = tempfile::tempdir().unwrap();
        let (app, cache) = (temp.path().join("demo"), temp.path().join("cache"));
        fs::create_dir_all(app.join("src")).unwrap();
        let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        fs::write(app.join("Cargo.toml"), manifest).unwrap();
        fs::write(app.join("src/lib.rs"), "pub fn run() {}\n").unwrap();
        let clippy = |options: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_mitts"))
                .arg("clippy")
                .args(options)
                .current_dir(&app)
                .env_remove("CARGO_TARGET_DIR")
                .env("MITTS_CACHE_DIR", &cache)
                .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
                .env("CARGO_TERM_COLOR", "always")
                .output()
                .unwrap()
        };
        let asked = ["--no-cache", "--verbose", "--timings", "--color", "never"];
        let out = clippy(&[fix, &asked].concat());
        assert!(out.status.success(), "{}", stderr(&out));
        let text = stderr(&out);
        let shows_command = text.contains("--crate-name demo");
        let has_escapes = text.contains('\u{1b}');
        let has_report = app.join("target/cargo-timings").is_dir();
        fs::remove_dir_all(app.join("target")).unwrap();
        let next = stderr(&clippy(&["--verbose"]));
        let was_cached = next.contains("[mitts::stats] compiled=0");

        let missing = clippy(&[fix, &["--package", "missing"]].concat());
        assert!(stderr(&missing).contains("did not match any packages"));
        fs::write(app.join("src/lib.rs"), "pub fn run( {}\n").unwrap();
        let broken = clippy(fix);
        (
            (shows_command, has_report, has_escapes, was_cached),
            [missing.status.code(), broken.status.code()],
        )
    };
    let without = run(&[]);
    assert_eq!(without.0, (true, true, false, false));
    assert_eq!(run(&["--fix", "--allow-no-vcs"]), without);
}

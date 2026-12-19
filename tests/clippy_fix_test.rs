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

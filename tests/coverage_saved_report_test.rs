/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts llvm-cov --no-report` runs the tests once, and each `mitts llvm-cov report` after it
//! writes one format from the saved profiles. `report` was taken for a test name: nothing ran,
//! the report showed zero coverage and the command succeeded (issue 382). The summary table has
//! no color codes in a pipe (issue 383).

use mitts::cli::coverage_tools::resolve_llvm_tool;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn llvm_tools_present() -> bool {
    let present =
        resolve_llvm_tool("llvm-profdata").is_some() && resolve_llvm_tool("llvm-cov").is_some();
    if !present {
        eprintln!("skipped: llvm-tools are not installed");
    }
    present
}

/// Two functions, each run by a test of its own.
fn package() -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    2\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn first() {\n        assert_eq!(super::one(), 1);\n    }\n\n    \
         #[test]\n    fn second() {\n        assert_eq!(super::two(), 2);\n    }\n}\n",
    )
    .unwrap();
    dir
}

fn mitts(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .args(args)
        .arg("--cache-dir")
        .arg(dir.join("cache"))
        .env("CARGO_HOME", dir.join("cargo-home"))
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CARGO_TERM_COLOR")
        .output()
        .unwrap()
}

fn succeed(dir: &Path, args: &[&str]) -> String {
    let output = mitts(dir, args);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}\n{stdout}\n{stderr}");
    stdout + &stderr
}

fn lcov(dir: &Path, args: &[&str], file: &str) -> String {
    let mut all = vec!["llvm-cov"];
    all.extend(args);
    all.extend(["--lcov", "--output-path", file]);
    succeed(dir, &all);
    fs::read_to_string(dir.join(file)).unwrap()
}

#[test]
fn reports_of_a_saved_run_need_no_second_test_run() {
    if !llvm_tools_present() {
        return;
    }
    let app = package();
    let dir = app.path();
    let direct = lcov(dir, &[], "direct.info");
    assert!(!direct.contains("DA:1,0"), "{direct}");

    let run = succeed(dir, &["llvm-cov", "--no-report"]);
    assert!(run.contains("running 2 tests"), "{run}");
    assert!(!run.contains("TOTAL"), "no report was asked for:\n{run}");

    assert_eq!(lcov(dir, &["report"], "saved.info"), direct);
    let table = succeed(dir, &["llvm-cov", "report", "--summary-only"]);
    assert!(table.contains("TOTAL"), "{table}");
    assert!(!table.contains("running"), "report runs nothing:\n{table}");
}

#[test]
fn runs_without_a_report_add_up_and_a_report_ends_them() {
    if !llvm_tools_present() {
        return;
    }
    let app = package();
    let dir = app.path();
    succeed(dir, &["llvm-cov", "--no-report", "first"]);
    let one = lcov(dir, &["report"], "one.info");
    assert!(one.contains("DA:1,1") && one.contains("DA:5,0"), "{one}");

    // The first run was reported, so these two start anew and count one run each.
    succeed(dir, &["llvm-cov", "--no-report", "first"]);
    succeed(dir, &["llvm-cov", "--no-report", "second"]);
    let both = lcov(dir, &["report"], "both.info");
    assert!(both.contains("DA:1,1") && both.contains("DA:5,1"), "{both}");
}

#[test]
fn a_report_without_saved_profiles_is_an_error() {
    if !llvm_tools_present() {
        return;
    }
    let app = package();
    let output = mitts(app.path(), &["llvm-cov", "report"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--no-report"), "{stderr}");
}

#[test]
fn the_summary_table_has_colors_only_when_they_are_asked_for() {
    if !llvm_tools_present() {
        return;
    }
    let app = package();
    let dir = app.path();
    succeed(dir, &["llvm-cov", "--no-report", "first"]);
    let table = |color: &[&str]| {
        let mut args = vec!["llvm-cov", "report"];
        args.extend(color);
        let text = succeed(dir, &args);
        let total = text.lines().find(|line| line.contains("TOTAL"));
        total.expect("the TOTAL row").to_string()
    };
    assert!(!table(&[]).contains('\u{1b}'));
    assert!(!table(&["--color", "never"]).contains('\u{1b}'));
    // LLVM colors a Windows console by calls, not by codes, so a pipe there never has them.
    #[cfg(unix)]
    assert!(table(&["--color", "always"]).contains('\u{1b}'));
}

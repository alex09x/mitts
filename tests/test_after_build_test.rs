/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts test` uses the libraries and programs `mitts build` made (#407). It compiled the whole
//! workspace again. Where the profiles differ, each command keeps its own.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

fn workspace(root: &Path, profiles: &str) {
    let write = |file: &str, text: &str| {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "Cargo.toml",
        &format!("[workspace]\nmembers = [\"kit\", \"mac\"]\nresolver = \"2\"\n\n{profiles}"),
    );
    write(
        "kit/Cargo.toml",
        "[package]\nname = \"kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"tool\"\npath = \"src/tool.rs\"\n\n[dependencies]\nmac = { path = \"../mac\" }\n",
    );
    write(
        "kit/src/lib.rs",
        "mac::nothing!();\npub fn one() -> i32 { 1 }\n#[test]\nfn unit() {}\n",
    );
    write(
        "kit/src/tool.rs",
        "fn main() { println!(\"{}\", kit::one()) }\n",
    );
    write(
        "kit/tests/it.rs",
        "#[test]\n#[should_panic]\nfn it() { assert_eq!(kit::one(), 2) }\n#[test]\nfn program() {\n    let out = std::process::Command::new(env!(\"CARGO_BIN_EXE_tool\")).output().unwrap();\n    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), kit::one().to_string());\n}\n",
    );
    write(
        "mac/Cargo.toml",
        "[package]\nname = \"mac\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n",
    );
    write(
        "mac/src/lib.rs",
        "#[proc_macro]\npub fn nothing(t: proc_macro::TokenStream) -> proc_macro::TokenStream { t }\n",
    );
}

/// The targets the command compiled.
fn compiled(root: &Path, args: &[&str]) -> BTreeSet<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("MITTS_LOG_COMPILE", "1")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_INCREMENTAL")
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}\n{text}");
    text.lines()
        .filter(|line| line.starts_with("[mitts::compile]"))
        .filter_map(|line| line.split("target=").nth(1)?.split(' ').next())
        .map(str::to_string)
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

const PROJECT: [&str; 3] = ["kit", "mac", "tool"];
const TESTS: [&str; 4] = ["it", "kit_unit_test", "mac_unit_test", "tool_bin_test"];

#[test]
fn a_test_run_compiles_only_the_tests_after_a_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root, "");
    assert_eq!(compiled(root, &["build"]), set(&PROJECT));
    assert_eq!(compiled(root, &["test"]), set(&TESTS));
    // Neither has taken the other's files away.
    assert_eq!(compiled(root, &["build"]), set(&[]));
    assert_eq!(compiled(root, &["test"]), set(&[]));

    // What one compiles after an edit the other one uses, from one incremental session.
    let source =
        "mac::nothing!();\npub fn one() -> i32 { 1 }\npub fn two() {}\n#[test]\nfn unit() {}\n";
    fs::write(root.join("kit/src/lib.rs"), source).unwrap();
    assert!(compiled(root, &["test"]).contains("kit"));
    assert_eq!(compiled(root, &["build"]), set(&[]));
    let sessions = fs::read_dir(root.join("target/debug/mitts-incremental")).unwrap();
    let of_kit = sessions
        .flatten()
        .filter_map(|unit| fs::read_dir(unit.path()).ok())
        .flatten()
        .flatten()
        .filter(|session| session.file_name().to_string_lossy().starts_with("kit-"))
        .count();
    // The library's and its unit tests'.
    assert_eq!(of_kit, 2);
}

#[test]
fn other_settings_for_tests_keep_the_two_apart() {
    for profiles in [
        "[profile.test]\nopt-level = 1\n",
        // Left out for tests, which cannot link a crate that aborts.
        "[profile.dev]\npanic = \"abort\"\n",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        workspace(root, profiles);
        compiled(root, &["build"]);
        let again = compiled(root, &["test"]);
        assert!(
            again.contains("kit") && again.contains("it"),
            "{profiles}\n{again:?}"
        );
        assert_eq!(compiled(root, &["build"]), set(&[]), "{profiles}");
        assert_eq!(compiled(root, &["test"]), set(&[]), "{profiles}");
    }
}

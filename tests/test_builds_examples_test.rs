/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts test` without a target selection builds the package's examples, as `cargo test`
//! does "to ensure they compile", into `<profile>/examples`, and does not run them. Tests
//! may start them from there: once_cell's `reentrant_init` runs
//! `<current_exe>/../../examples/reentrant_init_deadlocks` and failed under Mitts with
//! `No such file or directory`.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write_project(dir: &Path) {
    for sub in ["src", "examples", "tests"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"exdemo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [features]\nextra = []\n\n\
         [[example]]\nname = \"needs_extra\"\nrequired-features = [\"extra\"]\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "pub const GREETING: &str = \"hi\";\n",
    )
    .unwrap();
    // Running the example would leave a marker next to the manifest.
    fs::write(
        dir.join("examples/hello.rs"),
        "fn main() {\n    if std::env::args().nth(1).as_deref() != Some(\"--from-test\") {\n        \
         std::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/example-ran\"), \"\").unwrap();\n    }\n    \
         println!(\"{}\", exdemo::GREETING);\n}\n",
    )
    .unwrap();
    // Does not compile: building it without `extra` would fail the run.
    fs::write(
        dir.join("examples/needs_extra.rs"),
        "fn main() { missing() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("tests/spawn.rs"),
        "#[test]\nfn starts_the_built_example() {\n    \
         let mut exe = std::env::current_exe().unwrap();\n    exe.pop();\n    exe.pop();\n    \
         let bin = exe.join(\"examples\").join(\"hello\").with_extension(std::env::consts::EXE_EXTENSION);\n    \
         let out = std::process::Command::new(&bin).arg(\"--from-test\").output()\n        \
         .unwrap_or_else(|e| panic!(\"{}: {e}\", bin.display()));\n    \
         assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), \"hi\");\n}\n",
    )
    .unwrap();
}

#[test]
fn mitts_test_builds_examples_where_tests_find_them_and_does_not_run_them() {
    let cache = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    write_project(dir.path());

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["test", "--manifest-path"])
        .arg(dir.path().join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(cache.path())
        .env("CI", "true")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("run mitts");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("starts_the_built_example ... ok"),
        "the integration test starts the example from <profile>/examples:\n{text}"
    );
    assert!(
        !dir.path().join("example-ran").exists(),
        "mitts test builds examples but does not run them:\n{text}"
    );
}

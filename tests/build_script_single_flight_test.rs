/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The units of one package (library, its unit tests, integration tests) share one
//! build-script run on a cold build instead of each executing the script in parallel.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write_package(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"counted\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    // Every run appends one line next to the package: the unit count is the run count.
    fs::write(
        dir.join("build.rs"),
        r#"fn main() {
    let log = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("runs.log");
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(log).unwrap();
    use std::io::Write;
    writeln!(f, "run").unwrap();
    println!("cargo:rustc-env=COUNTED=yes");
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "pub fn tag() -> &'static str { env!(\"COUNTED\") }\n#[cfg(test)]\nmod t { #[test] fn unit() { assert_eq!(super::tag(), \"yes\"); } }\n",
    )
    .unwrap();
    fs::write(
        dir.join("tests/it.rs"),
        "#[test]\nfn it() { assert_eq!(counted::tag(), \"yes\"); }\n",
    )
    .unwrap();
}

/// Checking a recorded result reads what the script watches. Each unit of the package did it: a
/// package with 361 test executables read its sources 361 times in a build with nothing to do.
#[test]
fn a_recorded_result_is_checked_once_for_all_units() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("counted");
    write_package(&dir);
    let script = fs::read_to_string(dir.join("build.rs")).unwrap();
    let watched = "println!(\"cargo:rerun-if-changed=src\");\n    println!(\"cargo:rustc-env";
    let script = script.replace("println!(\"cargo:rustc-env", watched);
    fs::write(dir.join("build.rs"), script).unwrap();
    let hits = || {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["test", "--tests", "--no-run"])
            .current_dir(&dir)
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env("MITTS_TIMINGS", "1")
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{text}");
        let after = text.split("build_script_hits=").nth(1).expect(&text);
        after.split_whitespace().next().unwrap().to_string()
    };
    hits();
    assert_eq!(hits(), "1");
    let runs = fs::read_to_string(dir.join("runs.log")).unwrap();
    assert_eq!(runs.lines().count(), 1, "{runs}");
}

/// Where the store takes no build-script output, each unit has the files its own run made: those
/// of another unit go with that unit. (On Windows they are not made inside the store.)
#[cfg(unix)]
#[test]
fn files_that_could_not_be_stored_belong_to_one_unit() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("made");
    fs::create_dir_all(dir.join("src")).unwrap();
    let write = |name: &str, text: &str| fs::write(dir.join(name), text).unwrap();
    let manifest = "[package]\nname = \"made\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    write("Cargo.toml", manifest);
    let script = r#"fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(std::path::Path::new(&out).join("gen.rs"), "pub const N: u8 = 7;").unwrap();
}
"#;
    write("build.rs", script);
    let made = "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n";
    write("src/lib.rs", made);
    write(
        "src/main.rs",
        &format!("{made}fn main() {{ assert_eq!(N, made::N); }}\n"),
    );
    let store = dir.join("target/debug/.mitts-store/cas");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("build_scripts"), "in the way").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["run", "-j1"])
        .current_dir(&dir)
        .env("MITTS_CACHE_DIR", temp.path().join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}

#[test]
fn a_cold_build_runs_the_package_build_script_once_for_all_its_units() {
    let cache = TempDir::new().unwrap();
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("counted");
    write_package(&dir);
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["test", "--tests", "--no-run", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(cache.path())
        .env("CI", "true")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("run mitts");
    assert!(
        out.status.success(),
        "mitts test --no-run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let runs = fs::read_to_string(dir.join("runs.log")).unwrap_or_default();
    assert_eq!(
        runs.lines().count(),
        1,
        "lib, lib unit test and integration test must share one build-script run:\n{runs}"
    );
}

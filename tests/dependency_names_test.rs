/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names a crate may use for a dependency whose library is not called like its package (#425).
//! Cargo makes the name of the library visible, or the key of a renamed dependency.

use std::fs;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn manifest(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
}

/// Whether a package with this manifest and these files gets through `mitts <command>`.
fn builds(command: &str, rest: &str, files: &[(&str, String)]) -> bool {
    let temp = tempfile::tempdir().unwrap();
    let (dep, app) = (temp.path().join("dep"), temp.path().join("app"));
    write(
        &dep,
        "Cargo.toml",
        &manifest("a2a-lf", "[lib]\nname = \"a2a\"\n"),
    );
    write(&dep, "src/lib.rs", "pub const V: u8 = 1;\n");
    write(&app, "Cargo.toml", &manifest("my-app", rest));
    for (file, text) in files {
        write(&app, file, text);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .arg(command)
        .current_dir(&app)
        .env("MITTS_CACHE_DIR", temp.path().join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    let is_unknown = errors.contains("E0432") || errors.contains("E0433");
    assert!(output.status.success() || is_unknown, "{rest}: {errors}");
    output.status.success()
}

const PLAIN: &str = "a2a-lf = { path = \"../dep\" }\n";

#[test]
fn a_dependency_has_the_name_of_its_library_or_its_key() {
    let renamed = "other = { path = \"../dep\", package = \"a2a-lf\" }\n";
    let as_it_is = "a2a_lf = { path = \"../dep\", package = \"a2a-lf\" }\n";
    for (declared, name) in [(PLAIN, "a2a"), (renamed, "other"), (as_it_is, "a2a_lf")] {
        for used in ["a2a", "a2a_lf", "other"] {
            let source = format!("pub const V: u8 = {used}::V;\n");
            let script = format!("fn main() {{ assert_eq!({used}::V, 1) }}\n");
            let test = format!("#[test] fn t() {{ assert_eq!({used}::V, 1) }}\n");
            let empty = || ("src/lib.rs", String::new());
            for (command, table, files) in [
                ("check", "dependencies", vec![("src/lib.rs", source)]),
                (
                    "check",
                    "build-dependencies",
                    vec![empty(), ("build.rs", script)],
                ),
                (
                    "test",
                    "dev-dependencies",
                    vec![empty(), ("tests/t.rs", test)],
                ),
            ] {
                let is_built = builds(command, &format!("[{table}]\n{declared}"), &files);
                assert_eq!(
                    is_built,
                    used == name,
                    "[{table}] {declared} used as {used}"
                );
            }
        }
    }
}

#[test]
fn a_package_has_its_own_library_under_the_name_of_the_library() {
    for used in ["own_lib", "my_app"] {
        let main = format!("fn main() {{ assert_eq!({used}::V, 1) }}\n");
        let library = ("src/lib.rs", "pub const V: u8 = 1;\n".to_string());
        let files = [library, ("src/main.rs", main)];
        let is_built = builds("check", "[lib]\nname = \"own_lib\"\n", &files);
        assert_eq!(is_built, used == "own_lib", "{used}");
    }
}

/// A normal dependency is none of the build script's.
#[test]
fn a_build_script_has_the_build_dependencies_only() {
    let script = "fn main() { assert_eq!(a2a::V, 1) }\n".to_string();
    let files = [("src/lib.rs", String::new()), ("build.rs", script)];
    let normal = format!("[dependencies]\n{PLAIN}");
    assert!(!builds("check", &normal, &files));
    let both = format!("{normal}[build-dependencies]\n{PLAIN}");
    assert!(builds("check", &both, &files));
}

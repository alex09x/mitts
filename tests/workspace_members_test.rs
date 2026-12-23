/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The members of a workspace and the ones a command is for, as Cargo counts them. The
//! expectations are what Cargo 1.99 does in the same projects.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn package(dir: &Path, rest: &str) {
    let name = dir.file_name().unwrap().to_str().unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();
    let head = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    fs::write(dir.join("Cargo.toml"), head + rest).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
}

fn program(dir: &Path) {
    let name = dir.file_name().unwrap().to_str().unwrap();
    let text = format!("fn main() {{\n    println!(\"{name} runs\");\n}}\n");
    fs::write(dir.join("src/main.rs"), text).unwrap();
}

fn mitts(dir: &Path, cache: &Path, args: &[&str]) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(dir)
        .env("MITTS_CACHE_DIR", cache)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    let text = [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text));
    let text = text.concat();
    (output, text)
}

/// `reached` is a member because the package that is listed depends on it by `path`. Commands
/// that name it said that there is no such package, and none worked in its directory.
#[test]
fn a_member_that_is_only_a_path_dependency_is_one_for_every_command() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let dependency = "[dependencies]\nreached = { path = \"PATH\" }\n";
    // Reached from a listed member, and from the root package of a workspace that lists none.
    let listed = temp.path().join("listed");
    package(
        &listed.join("app"),
        &dependency.replace("PATH", "../reached"),
    );
    fs::write(
        listed.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    let rooted = temp.path().join("rooted");
    package(
        &rooted,
        &(dependency.replace("PATH", "reached") + "[workspace]\n"),
    );
    for root in [&listed, &rooted] {
        let reached = root.join("reached");
        package(&reached, "");
        program(&reached);
        fs::create_dir_all(reached.join("tests")).unwrap();
        fs::write(reached.join("tests/it.rs"), "#[test]\nfn passes() {}\n").unwrap();
        for (dir, args, expected) in [
            (
                root,
                &["test", "-p", "reached", "--test", "it"][..],
                "passes ... ok",
            ),
            (
                root,
                &["test", "--workspace", "--test", "it"],
                "passes ... ok",
            ),
            (root, &["run", "-q", "-p", "reached"], "reached runs"),
            (root, &["check", "-p", "reached"], ""),
            (root, &["fmt", "-p", "reached", "--check"], ""),
            (
                root,
                &["package", "-p", "reached", "--list", "--allow-dirty"],
                "tests/it.rs",
            ),
            (&reached, &["build"], ""),
            (&reached, &["run", "-q"], "reached runs"),
        ] {
            let (output, text) = mitts(dir, &cache, args);
            assert!(output.status.success(), "{args:?} in {dir:?}\n{text}");
            assert!(text.contains(expected), "{args:?} in {dir:?}\n{text}");
        }
        assert!(!reached.join("target").exists(), "the workspace has one");
        let args = ["locate-project", "--workspace", "--message-format=plain"];
        let (output, _) = mitts(&reached, &cache, &args);
        let found = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let found = Path::new(&found).canonicalize().unwrap();
        assert_eq!(found, root.join("Cargo.toml").canonicalize().unwrap());
    }

    // One that nothing reaches is refused, as with Cargo.
    package(&listed.join("stray"), "");
    let (output, _) = mitts(&listed.join("stray"), &cache, &["build"]);
    assert!(!output.status.success());
}

/// `last` is reached through the dev-dependencies of a member that is itself only reached.
#[test]
fn members_are_reached_through_dev_dependencies_too() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("w");
    let on = |kind: &str, name: &str| format!("[{kind}]\n{name} = {{ path = \"../{name}\" }}\n");
    package(&root.join("first"), &on("dependencies", "middle"));
    package(&root.join("middle"), &on("dev-dependencies", "last"));
    package(&root.join("last"), "");
    let test = "#[test]\nfn of_the_last() {}\n";
    fs::write(root.join("last/src/lib.rs"), test).unwrap();
    let manifest = "[workspace]\nmembers = [\"first\"]\nresolver = \"2\"\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let (output, text) = mitts(&root, &cache, &["test", "--workspace"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("of_the_last ... ok"), "{text}");
}

/// A member may lie outside the directory of the workspace, and be a default one.
#[test]
fn a_default_member_may_lie_outside_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("w");
    fs::create_dir_all(&root).unwrap();
    package(&temp.path().join("beside"), "workspace = \"../w\"\n");
    let manifest = "[workspace]\nmembers = [\"../beside\"]\ndefault-members = [\"../beside\"]\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let (output, text) = mitts(&root, &cache, &["build"]);
    assert!(output.status.success(), "{text}");
    assert!(root.join("target/debug/libbeside.rlib").exists(), "{text}");
}

/// `mitts build` stopped with `selected workspace packages ["root"] are missing from the build
/// graph`.
#[test]
fn default_members_may_leave_the_root_package_out() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("root");
    let workspace = "[workspace]\nmembers = [\"crates/*\"]\ndefault-members = [\"crates/a*\"]\n";
    package(&root, workspace);
    program(&root);
    for name in ["a", "ab", "c"] {
        package(&root.join("crates").join(name), "");
    }
    program(&root.join("crates/a"));
    let built = |args: &[&str]| {
        let _ = fs::remove_dir_all(root.join("target"));
        let (output, text) = mitts(&root, &cache, args);
        assert!(output.status.success(), "{args:?}\n{text}");
        let mut built = Vec::new();
        for name in ["a", "ab", "c", "root"] {
            if root.join(format!("target/debug/lib{name}.rlib")).exists() {
                built.push(name);
            }
        }
        built
    };
    assert_eq!(built(&["build"]), ["a", "ab"]);
    assert_eq!(built(&["build", "-p", "root"]), ["root"]);
    assert_eq!(built(&["build", "--workspace"]), ["a", "ab", "c", "root"]);
    let (output, text) = mitts(&root, &cache, &["run", "-q"]);
    assert!(output.status.success() && text.contains("a runs"), "{text}");
    let (_, text) = mitts(&root, &cache, &["tree", "--prefix", "none", "-f", "{p}"]);
    let names: Vec<&str> = text.lines().filter_map(|l| l.split(' ').next()).collect();
    assert_eq!(names, ["a", "", "ab"], "{text}");
}

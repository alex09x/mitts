/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */
//! A project is checked, then another build with the same cache compiles one of its
//! dependencies, for the `.rlib`. The `.rmeta` of that build differs from the check's: the next
//! check in a fresh checkout compiled the dependents of the dependency once more and the cache
//! grew, so CI uploaded it again without a change in the project (issue 385).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// `app` uses `dependency`: the vendored registry crate `outer`, which uses `inner`, or `inner`.
fn checkout(root: &Path, dependency: &str) {
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let source = "registry+https://github.com/rust-lang/crates.io-index";
    let sums = [("inner", "1".repeat(64)), ("outer", "2".repeat(64))];
    for (name, sum) in &sums {
        let deps = if *name == "outer" {
            "[dependencies]\ninner = \"1\"\n"
        } else {
            ""
        };
        write(
            &format!("vendor/{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n{deps}"
            ),
        );
        write(
            &format!("vendor/{name}/.cargo-checksum.json"),
            &format!("{{\"files\":{{}},\"package\":\"{sum}\"}}"),
        );
    }
    write(
        "vendor/inner/src/lib.rs",
        // Only a build puts the optimized code of generic and inline functions into the metadata.
        "#[inline]\npub fn same<T: Copy>(x: T) -> T { x }\n\n#[inline]\npub fn twice(x: u32) -> u32 { same(x) + same(x) }\n",
    );
    write(
        "vendor/outer/src/lib.rs",
        "pub fn four_times(x: u32) -> u32 { inner::twice(inner::twice(x)) }\n",
    );
    write(
        "Cargo.toml",
        &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency} = \"1\"\n"),
    );
    write("src/main.rs", "fn main() {}\n");
    let lock = |name: &str, sum: &str, deps: &str| {
        format!("\n[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"{source}\"\nchecksum = \"{sum}\"\n{deps}")
    };
    write(
        "Cargo.lock",
        &format!(
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"{dependency}\",\n]\n{}{}",
            lock("inner", &sums[0].1, ""),
            if dependency == "outer" {
                lock("outer", &sums[1].1, "dependencies = [\n \"inner\",\n]\n")
            } else {
                String::new()
            },
        ),
    );
    write(
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = \"vendor\"\n",
    );
}

/// The dependencies this command compiled.
fn compiled(root: &Path, cache: &Path, args: &[&str]) -> BTreeSet<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(root)
        .args(args)
        .args(["--locked", "--offline", "--cache-dir"])
        .arg(cache)
        .env("MITTS_LOG_COMPILE", "1")
        .env("CARGO_HOME", root.join("cargo-home"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}\n{stderr}");
    stderr
        .lines()
        .filter_map(|line| line.strip_prefix("[mitts::compile] package="))
        .filter_map(|rest| rest.split(' ').next())
        .filter(|name| *name != "app")
        .map(str::to_string)
        .collect()
}

/// The names in the shared store that say what it holds.
fn store_files(dir: &Path, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let (path, name) = (entry.path(), entry.file_name().into_string().unwrap());
        if path.is_dir() {
            if !["tmp", "locks", "toolchain", "env_macros", "jobserver"].contains(&name.as_str()) {
                store_files(&path, found);
            }
        } else {
            found.insert(path.display().to_string());
        }
    }
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn a_check_after_a_build_of_a_dependency_compiles_nothing_again() {
    for check in ["check", "clippy"] {
        let cache = TempDir::new().unwrap();
        let (app, tool) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        checkout(app.path(), "outer");
        checkout(tool.path(), "inner");
        let run = |root: &Path, command: &str| compiled(root, cache.path(), &[command]);
        assert_eq!(run(app.path(), check), names(&["inner", "outer"]));
        assert_eq!(run(tool.path(), "build"), names(&["inner"]));
        let mut before = BTreeSet::new();
        store_files(cache.path(), &mut before);

        let fresh = TempDir::new().unwrap();
        checkout(fresh.path(), "outer");
        assert_eq!(run(fresh.path(), check), names(&[]), "{check} again");
        let mut after = BTreeSet::new();
        store_files(cache.path(), &mut after);
        let new: Vec<_> = after.difference(&before).collect();
        assert!(new.is_empty(), "{check}: the store grew by {new:#?}");
    }
}

#[test]
fn a_check_of_a_built_project_uses_what_the_build_compiled() {
    let (cache, app) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    checkout(app.path(), "outer");
    let built = compiled(app.path(), cache.path(), &["build"]);
    assert_eq!(built, names(&["inner", "outer"]));
    assert_eq!(compiled(app.path(), cache.path(), &["check"]), names(&[]));
}

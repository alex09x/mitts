/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A dependency from outside the workspace that builds a `cdylib` next to its Rust library
//! (`oxc_sourcemap`), built twice in one graph: for the build script and for the package,
//! with different features. Mitts gave such a unit no `-C metadata` or `-C extra-filename`, so
//! both builds wrote `libnat.rlib` into the build's dependency directory; whichever came last
//! replaced the other, and a dependent compiled against the wrong one failed with E0463
//! "can't find crate" or a missing item (E0425). Cargo puts the unit's key in those names.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// `mitts test --no-run`: test, check and clippy stage dependencies in a per-build directory
/// under their file names, where the two builds of nat met.
fn build(temp: &Path, app: &Path) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["test", "--no-run", "-v", "--manifest-path"])
        .arg(app.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .env("CI", "true")
        .env("CARGO_HOME", temp.join("cargo_home"))
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// The paths every printed rustc command passes as `--extern nat=…`.
fn nat_externs(out: &Output) -> BTreeSet<String> {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut paths = BTreeSet::new();
    for line in stderr.lines() {
        let mut words = line.split_whitespace();
        while let Some(word) = words.next() {
            if word.trim_matches('\'') == "--extern" {
                let value = words.next().unwrap_or_default().trim_matches('\'');
                if let Some(path) = value.strip_prefix("nat=") {
                    paths.insert(path.to_string());
                }
            }
        }
    }
    paths
}

#[test]
fn host_and_target_builds_of_a_cdylib_dependency_keep_their_own_files() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("repo");
    write(
        &repo.join("Cargo.toml"),
        "[package]\nname = \"nat\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lib]\ncrate-type = [\"lib\", \"cdylib\"]\n\n[features]\nextra = []\n",
    );
    write(
        &repo.join("src/lib.rs"),
        "pub fn base() -> u32 { 1 }\n#[cfg(feature = \"extra\")]\npub fn extra() -> u32 { 2 }\n\
         #[cfg(not(feature = \"extra\"))]\npub fn plain() -> u32 { 3 }\n",
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "nat"]);

    let url = format!("file://{}", repo.display());
    let app = temp.path().join("app");
    write(
        &app.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nnat = {{ git = \"{url}\", features = [\"extra\"] }}\n\n\
             [build-dependencies]\nnat = {{ git = \"{url}\" }}\n"
        ),
    );
    // Each side uses an item only its own build of nat has.
    let sources = |n: u32| {
        write(
            &app.join("build.rs"),
            &format!("fn main() {{ assert_eq!(nat::plain() + {n}, 3 + {n}); }}\n"),
        );
        write(
            &app.join("src/main.rs"),
            &format!("fn main() {{ println!(\"{{}}\", nat::base() + nat::extra() + {n}); }}\n"),
        );
    };
    sources(0);
    fs::create_dir_all(temp.path().join("cargo_home")).unwrap();
    build(temp.path(), &app);

    // Both builds of nat now come from the cache into one dependency directory, and the build
    // script and the binary compile again against them.
    sources(1);
    let warm = build(temp.path(), &app);
    let externs = nat_externs(&warm);
    let names: BTreeSet<_> = externs
        .iter()
        .filter_map(|p| Path::new(p).file_name())
        .collect();
    assert_eq!(
        names.len(),
        2,
        "one file name per build of nat: {externs:?}"
    );
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 109: a Cargo copy of either whose `serde` dependency had lost `optional = true`.
//! Cargo builds its unpacked copy as it finds it but plans the package from the index, so
//! serde kept its published features. Mitts planned from the copy's manifest, turned serde's
//! `derive` on and failed with E0463. An edited copy is built as it is (issue 143), with the
//! dependencies and features of the published package.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use tempfile::TempDir;

const INDEX_DIR: &str = "index.crates.io-1949cf8c6b5b557f";
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn write_file(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Unpacks `<name>` 0.1.0 the way Cargo does (`.cargo-ok` last) and keeps its archive in
/// Cargo's download cache. The copy's directory and the archive's checksum.
fn publish(cargo_home: &Path, name: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let package = format!("{name}-0.1.0");
    let dir = cargo_home
        .join("registry/src")
        .join(INDEX_DIR)
        .join(&package);
    for (rel, text) in files {
        write_file(&dir.join(rel), text);
    }
    let mut archive = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut archive, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (rel, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{package}/{rel}"), text.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let cache = cargo_home.join("registry/cache").join(INDEX_DIR);
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join(format!("{package}.crate")), &archive).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    fs::write(dir.join(".cargo-ok"), "{\"v\":1}").unwrap();
    std::thread::sleep(Duration::from_millis(30));
    (dir, mitts::core::hash::Sha256::digest(&archive))
}

const GADGET_MANIFEST: &str =
    "[package]\nname = \"gadget\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
    [features]\nboom = []\n";
const GADGET_LIB: &str =
    "#[cfg(feature = \"boom\")]\ncompile_error!(\"gadget was built with boom\");\n\
     pub fn gadget() -> u32 { 7 }\n";

/// `gadget` is optional with `boom`, and the `loud` feature is off by default.
const HELPER_MANIFEST: &str =
    "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
    [features]\nloud = []\n\n\
    [dependencies.gadget]\nversion = \"0.1\"\noptional = true\nfeatures = [\"boom\"]\n";
const HELPER_LIB: &str =
    "#[cfg(feature = \"loud\")]\ncompile_error!(\"helper was built with loud\");\n\
     pub fn helper() -> u32 { 1 }\n";

/// The edit: `gadget` required, `loud` on by default, and a changed source file.
const EDITED_MANIFEST: &str =
    "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
    [features]\ndefault = [\"loud\"]\nloud = []\n\n\
    [dependencies.gadget]\nversion = \"0.1\"\nfeatures = [\"boom\"]\n";
const EDITED_LIB: &str =
    "#[cfg(feature = \"loud\")]\ncompile_error!(\"helper was built with loud\");\n\
     pub fn helper() -> u32 { 2 }\n";

fn project(root: &Path, helper_sum: &str, gadget_sum: &str) {
    write_file(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nhelper = \"0.1\"\ngadget = \"0.1\"\n",
    );
    // The lock Cargo writes for the published packages: helper depends on nothing.
    write_file(
        &root.join("app/Cargo.lock"),
        &format!(
            "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\
             dependencies = [\"gadget\", \"helper\"]\n\n\
             [[package]]\nname = \"gadget\"\nversion = \"0.1.0\"\nsource = \"{CRATES_IO}\"\n\
             checksum = \"{gadget_sum}\"\n\n\
             [[package]]\nname = \"helper\"\nversion = \"0.1.0\"\nsource = \"{CRATES_IO}\"\n\
             checksum = \"{helper_sum}\"\n"
        ),
    );
    write_file(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"helper={} gadget={}\", helper::helper(), gadget::gadget()); }\n",
    );
}

fn build(root: &Path) -> Output {
    invoke(root, &["build", "-vv"])
}

fn invoke(root: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.args(args);
    if args[0] != "explain" {
        cmd.arg("--offline");
    }
    cmd.arg("--cache-dir")
        .arg(root.join("mitts-cache"))
        .current_dir(root.join("app"))
        .env("CARGO_HOME", root.join("cargo-home"))
        .env_remove("MITTS_CACHE_DIR");
    for name in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_TARGET",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
    ] {
        cmd.env_remove(name);
    }
    cmd.output().expect("run Mitts")
}

fn registry(root: &Path) -> PathBuf {
    let home = root.join("cargo-home");
    let (_, gadget) = publish(
        &home,
        "gadget",
        &[("Cargo.toml", GADGET_MANIFEST), ("src/lib.rs", GADGET_LIB)],
    );
    let (dir, helper) = publish(
        &home,
        "helper",
        &[("Cargo.toml", HELPER_MANIFEST), ("src/lib.rs", HELPER_LIB)],
    );
    project(root, &helper, &gadget);
    dir
}

#[test]
fn a_selected_registry_dependency_is_a_real_root() {
    for cmd in ["build", "check"] {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        registry(root);
        write_file(
            &root.join("app/src/main.rs"),
            "compile_error!(\"not selected\");",
        );
        let out = invoke(root, &[cmd, "-p", "gadget@0.1.0"]);
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && text.contains("compiled=1"),
            "{text}"
        );
        assert!(!invoke(root, &[cmd, "-p", "unknown"]).status.success());
    }
}

#[test]
fn target_debris_is_not_an_edit_but_an_actual_source_change_is() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let helper = registry(root);
    write_file(&helper.join("target/x/marker.json"), "{}");
    assert!(invoke(root, &["build"]).status.success());
    fs::rename(root.join("app"), root.join("first")).unwrap();
    for name in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
        let text = fs::read_to_string(root.join("first").join(name)).unwrap();
        write_file(&root.join("app").join(name), &text);
    }
    let second = invoke(root, &["build"]);
    let text = String::from_utf8_lossy(&second.stderr);
    assert!(
        second.status.success() && text.contains("cached=2"),
        "{text}"
    );
    write_file(&helper.join("src/lib.rs"), EDITED_LIB);
    let edited = invoke(root, &["build", "--target-dir", "changed"]);
    let text = String::from_utf8_lossy(&edited.stderr);
    assert!(
        edited.status.success() && text.contains("edited copy"),
        "{text}"
    );
    assert!(text.contains("lib.rs"), "{text}");
    let app = root
        .join("app/changed/debug/app")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let run = Command::new(app).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "helper=2 gadget=7"
    );
    let explain = invoke(root, &["explain"]);
    let text = String::from_utf8_lossy(&explain.stdout);
    assert!(
        text.contains("edited copy") && text.contains("lib.rs"),
        "{text}"
    );
}

#[test]
fn an_edited_cargo_copy_builds_its_files_with_the_published_dependencies_and_features() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let cargo_home = root.join("cargo-home");
    let (_, gadget_sum) = publish(
        &cargo_home,
        "gadget",
        &[("Cargo.toml", GADGET_MANIFEST), ("src/lib.rs", GADGET_LIB)],
    );
    let (helper, helper_sum) = publish(
        &cargo_home,
        "helper",
        &[("Cargo.toml", HELPER_MANIFEST), ("src/lib.rs", HELPER_LIB)],
    );
    project(root, &helper_sum, &gadget_sum);
    fs::write(helper.join("Cargo.toml"), EDITED_MANIFEST).unwrap();
    fs::write(helper.join("src/lib.rs"), EDITED_LIB).unwrap();

    let out = build(root);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("helper 0.1.0: built from the edited copy"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("Cargo.lock does not cover this build"),
        "{stderr}"
    );
    let run = Command::new(root.join("app/target/debug/app"))
        .output()
        .unwrap();
    // The copy's source file, the published package's features.
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "helper=2 gadget=7"
    );
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `--message-format json` names what was built as Cargo does (#403): a `compiler-artifact` for
//! every target and a `build-script-executed` for every build script. Mitts had neither for
//! `build` and `check`, and described the test executables of `test` wrongly.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A package with a target of each kind and names that differ from the package's.
///
/// Cargo builds a selected proc macro a second time when its profile is another than the one
/// for the host; here both are the same.
fn workspace(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"my-kit\", \"mac-kit\"]\nresolver = \"2\"\n\n\
         [profile.dev]\ndebug = \"line-tables-only\"\noverflow-checks = false\n\n\
         [profile.dev.build-override]\ndebug = \"line-tables-only\"\n\n\
         [profile.release.build-override]\nopt-level = 3\n",
    );
    write(
        root,
        "my-kit/Cargo.toml",
        "[package]\nname = \"my-kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [features]\ndefault = [\"one\"]\none = []\ntwo = []\n\n\
         [lib]\nname = \"engine\"\ncrate-type = [\"lib\", \"cdylib\"]\ndoctest = false\n\n\
         [[bin]]\nname = \"my-tool\"\npath = \"src/my-tool.rs\"\nrequired-features = [\"one\"]\n\n\
         [[test]]\nname = \"own\"\nharness = false\n\n\
         [[example]]\nname = \"plug\"\ncrate-type = [\"cdylib\"]\n\n\
         [dependencies]\nmac-kit = { path = \"../mac-kit\" }\n",
    );
    write(
        root,
        "my-kit/build.rs",
        "fn main() {\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    println!(\"cargo:rustc-cfg=built\");\n    \
         println!(\"cargo:rustc-env=MADE_BY=script\");\n    println!(\"cargo:rustc-check-cfg=cfg(built)\");\n    \
         println!(\"cargo:rustc-link-search=native={}\", std::env::var(\"OUT_DIR\").unwrap());\n}\n",
    );
    let test = "#[test]\nfn ok() {}\n";
    write(
        root,
        "my-kit/src/lib.rs",
        &format!("mac_kit::nothing!();\npub fn id() {{}}\n{test}"),
    );
    write(
        root,
        "my-kit/src/my-tool.rs",
        &format!("fn main() {{ engine::id() }}\n{test}"),
    );
    write(root, "my-kit/tests/it-b.rs", test);
    write(root, "my-kit/tests/own.rs", "fn main() {}\n");
    write(root, "my-kit/benches/speed.rs", test);
    write(
        root,
        "my-kit/examples/shown.rs",
        "fn main() { engine::id() }\n",
    );
    write(
        root,
        "my-kit/examples/plug.rs",
        "#[no_mangle]\npub extern \"C\" fn plug() {}\n",
    );
    write(
        root,
        "mac-kit/Cargo.toml",
        "[package]\nname = \"mac-kit\"\nversion = \"0.2.0\"\nedition = \"2018\"\n\n[lib]\nproc-macro = true\n",
    );
    write(
        root,
        "mac-kit/src/lib.rs",
        &format!("use proc_macro::TokenStream;\n#[proc_macro]\npub fn nothing(input: TokenStream) -> TokenStream {{ input }}\n{test}"),
    );
}

/// The path as the tools write it: without links, and without the `\\?\` that
/// `canonicalize` adds on Windows.
fn plain(dir: &Path) -> std::path::PathBuf {
    let dir = fs::canonicalize(dir).unwrap();
    std::path::PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"))
}

/// The records of a run in the workspace, with its path written as `WS`.
fn records(tool: &str, root: &Path, args: &[&str]) -> Vec<Value> {
    let output = Command::new(tool)
        .args(args)
        .arg("--message-format=json")
        .current_dir(root)
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("CARGO_INCREMENTAL", "0")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{tool} {args:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The path as JSON writes it, and as a `path+file` URL.
    let json_root = json!(root).to_string();
    let url_root = root.to_string_lossy().replace('\\', "/");
    let url_root = format!("path+file:///{}", url_root.trim_start_matches('/'));
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            for record in serde_json::from_str::<Value>(line).iter() {
                for file in record["filenames"].as_array().into_iter().flatten() {
                    let file = file.as_str().unwrap();
                    assert!(Path::new(file).is_file(), "{tool}: no {file}\n{line}");
                }
            }
            line.replace(&url_root, "path+file:///WS")
                .replace(json_root.trim_matches('"'), "WS")
        })
        .map(|line| serde_json::from_str(&line).expect(&line))
        .collect()
}

/// What the records say apart from the names of files, which carry each tool's own hashes, and
/// from `fresh`: the tools reuse what other commands built in different measure. A build
/// script's executable is left out: Mitts has no record for it.
fn said(records: &[Value]) -> BTreeSet<String> {
    let mut said = BTreeSet::new();
    for record in records {
        let mut record = record.clone();
        match record["reason"].as_str().unwrap() {
            "compiler-artifact" if record["target"]["kind"][0] == "custom-build" => continue,
            "compiler-artifact" => {
                record["executable"] = json!(record["executable"].is_string());
                record.as_object_mut().unwrap().remove("filenames");
                record.as_object_mut().unwrap().remove("fresh");
            }
            "build-script-executed" => {
                let out = record["out_dir"].as_str().unwrap().to_string();
                assert_eq!(record["linked_paths"], json!([format!("native={out}")]));
                record["linked_paths"] = json!(1);
                record["out_dir"] = json!(true);
            }
            _ => {}
        }
        said.insert(record.to_string());
    }
    said
}

fn cargo() -> Option<String> {
    let cargo = std::env::var("REFERENCE_CARGO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "cargo".to_string());
    let version = Command::new(&cargo).arg("--version").output();
    if version.is_ok_and(|o| o.status.success()) {
        return Some(cargo);
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "CI must provide cargo as the reference"
    );
    eprintln!("skipped: cargo is not on PATH");
    None
}

#[test]
fn every_target_is_reported_as_cargo_reports_it() {
    let Some(cargo) = cargo() else { return };
    let temp = tempfile::tempdir().unwrap();
    let base = plain(temp.path());
    let (theirs, ours) = (base.join("c"), base.join("m"));
    workspace(&theirs);
    workspace(&ours);
    for args in [
        &["build"][..],
        &["build", "--all-targets", "--features", "my-kit/two"],
        &["check", "--release"],
        &["test", "--no-run"],
        &["rustc", "-p", "my-kit", "--lib"],
        &[
            "rustc",
            "-p",
            "my-kit",
            "--lib",
            "--crate-type",
            "staticlib",
        ],
        &["rustc", "-p", "my-kit", "--bin", "my-tool"],
    ] {
        let expected = said(&records(&cargo, &theirs, args));
        let mitts = env!("CARGO_BIN_EXE_mitts");
        let actual = said(&records(mitts, &ours, args));
        // With nothing to compile the records are the same.
        let again = records(mitts, &ours, args);
        assert_eq!(said(&again), actual, "{args:?}");
        for record in again.iter().filter(|r| r["reason"] == "compiler-artifact") {
            assert_eq!(record["fresh"], true, "{args:?} {record}");
        }
        let missing: Vec<_> = expected.difference(&actual).collect();
        let extra: Vec<_> = actual.difference(&expected).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{args:?}\ncargo: {missing:#?}\nmitts: {extra:#?}"
        );
    }
}

/// The files a user looks for are the ones in `target/`.
#[test]
fn records_name_the_files_in_the_target_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path());
    workspace(&root);
    let mitts = env!("CARGO_BIN_EXE_mitts");
    let records = records(mitts, &root, &["build", "--all-targets"]);
    let files = |name: &str, kind: &str| -> Vec<String> {
        records
            .iter()
            .filter(|r| r["target"]["name"] == name && r["target"]["kind"][0] == kind)
            .filter(|r| r["profile"]["test"] == false)
            .flat_map(|r| r["filenames"].as_array().unwrap())
            .map(|f| f.as_str().unwrap().replace("\\\\", "/").replace('\\', "/"))
            .collect()
    };
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX, EXE_SUFFIX};
    assert_eq!(
        files("engine", "lib"),
        [
            "WS/target/debug/libengine.rlib".to_string(),
            format!("WS/target/debug/{DLL_PREFIX}engine{DLL_SUFFIX}")
        ]
    );
    assert_eq!(
        files("my-tool", "bin"),
        [format!("WS/target/debug/my-tool{EXE_SUFFIX}")]
    );
    assert_eq!(
        files("plug", "example"),
        [format!(
            "WS/target/debug/examples/{DLL_PREFIX}plug{DLL_SUFFIX}"
        )]
    );
}

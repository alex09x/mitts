/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts metadata` prints the document `cargo metadata` prints (#404). It left out packages that
//! only other platforms need, the features of optional dependencies and the benchmarks.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn package(root: &Path, dir: &str, rest: &str, files: &[&str]) {
    let name = dir.rsplit('/').next().unwrap();
    let dir = root.join(dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}"),
    )
    .unwrap();
    for file in files {
        let file = dir.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "fn main() {}\n").unwrap();
    }
}

fn workspace(root: &Path) {
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"tool\"]\nexclude = [\"outside\"]\nresolver = \"2\"\n\n\
         [workspace.metadata.release]\nbranch = \"main\"\n\n[workspace.package]\nlicense-file = \"LICENSE\"\n",
    )
    .unwrap();
    fs::write(root.join("LICENSE"), "").unwrap();
    package(
        root,
        "app",
        "license-file.workspace = true\ncategories = [\"cli\"]\nkeywords = [\"k\"]\npublish = false\n\n\
         [package.metadata.docs.rs]\ntargets = [\"x\"]\n\n\
         [lib]\nname = \"engine\"\ncrate-type = [\"rlib\", \"cdylib\"]\ndoctest = false\n\n\
         [[bin]]\nname = \"z-tool\"\npath = \"src/z.rs\"\ndoc = false\n\n\
         [[example]]\nname = \"plug\"\ncrate-type = [\"cdylib\"]\nrequired-features = [\"extra\"]\n\n\
         [[example]]\nname = \"tested\"\ntest = true\n\n[[bench]]\nname = \"speed\"\nharness = false\n\n\
         [features]\ndefault = [\"extra\"]\nextra = [\"dep:hidden\", \"maybe/more\"]\n\n\
         [dependencies]\ntool = { path = \"../tool\" }\nhidden = { path = \"../outside/hidden\", optional = true }\n\
         maybe = { path = \"../outside/maybe\", optional = true }\nnever = { path = \"../outside/never\", optional = true }\n\
         renamed = { package = \"other-name\", path = \"../outside/other-name\", version = \"0.1\" }\n\n\
         [dev-dependencies]\nmaybe = { path = \"../outside/maybe\" }\n\n\
         [build-dependencies]\ntool = { path = \"../tool\" }\n\n\
         [target.'cfg(any(windows,target_os=\"wasi\",))'.dependencies]\nelsewhere = { path = \"../outside/elsewhere\" }\n\n\
         [target.'cfg(not(unix))'.build-dependencies]\nelsewhere = { path = \"../outside/elsewhere\" }\n\n\
         [target.x86_64-pc-windows-msvc.dependencies]\nelse-where = { path = \"../outside/else-where\" }\n",
        &[
            "src/lib.rs",
            "src/z.rs",
            "src/bin/a-tool.rs",
            "examples/plug.rs",
            "examples/tested.rs",
            "examples/plain/main.rs",
            "tests/it.rs",
            "benches/speed.rs",
            "build.rs",
            "README.md",
        ],
    );
    package(root, "tool", "", &["src/lib.rs"]);
    package(root, "outside/hidden", "", &["src/lib.rs"]);
    package(
        root,
        "outside/maybe",
        "\n[features]\nmore = []\n",
        &["src/lib.rs"],
    );
    package(root, "outside/never", "", &["src/lib.rs"]);
    // The dev-dependencies of a package outside the workspace are no edges.
    package(
        root,
        "outside/other-name",
        "\n[dependencies]\nmaybe = { path = \"../maybe\" }\n\n[dev-dependencies]\nmaybe = { path = \"../maybe\" }\n",
        &["src/lib.rs"],
    );
    package(root, "outside/elsewhere", "", &["src/lib.rs"]);
    package(
        root,
        "outside/else-where",
        "\n[lib]\nproc-macro = true\n",
        &["src/lib.rs"],
    );
}

/// The document of `tool`, with the workspace's path written as `WS`.
fn document(tool: &str, root: &Path, args: &[&str]) -> Value {
    let output = Command::new(tool)
        .args(["metadata", "--format-version", "1", "--offline"])
        .args(args)
        .current_dir(root)
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{tool} {args:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json_root = json!(root).to_string();
    let url_root = root.to_string_lossy().replace('\\', "/");
    let url_root = format!("path+file:///{}", url_root.trim_start_matches('/'));
    let text = String::from_utf8_lossy(&output.stdout)
        .replace(&url_root, "path+file:///WS")
        .replace(json_root.trim_matches('"'), "WS");
    let mut document: Value = serde_json::from_str(&text).unwrap();
    // The order of an edge's kinds says nothing.
    for node in document["resolve"]["nodes"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        for dep in node["deps"].as_array_mut().into_iter().flatten() {
            let kinds = dep["dep_kinds"].as_array_mut().unwrap();
            kinds.sort_by_key(Value::to_string);
        }
    }
    document
}

/// Where two documents differ, `path: theirs | ours`.
fn differences(path: &str, theirs: &Value, ours: &Value, found: &mut Vec<String>) {
    match (theirs, ours) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let missing = Value::String("<absent>".to_string());
                let (a, b) = (
                    a.get(key).unwrap_or(&missing),
                    b.get(key).unwrap_or(&missing),
                );
                differences(&format!("{path}.{key}"), a, b, found);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}[{i}]"), a, b, found);
            }
        }
        _ if theirs == ours => {}
        _ => found.push(format!("{path}: {theirs} | {ours}")),
    }
}

#[test]
fn the_document_is_the_one_cargo_prints() {
    let cargo = std::env::var("REFERENCE_CARGO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "cargo".to_string());
    if !Command::new(&cargo)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must provide cargo as the reference"
        );
        eprintln!("skipped: cargo is not on PATH");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
    let (theirs, ours) = (base.join("c"), base.join("m"));
    workspace(&theirs);
    workspace(&ours);
    for args in [
        &[][..],
        &["--no-deps"],
        &["--all-features"],
        &["--no-default-features"],
        &["--filter-platform", "x86_64-pc-windows-msvc"],
        &["--filter-platform", "x86_64-unknown-linux-gnu"],
    ] {
        let expected = document(&cargo, &theirs, args);
        let mut actual = document(env!("CARGO_BIN_EXE_mitts"), &ours, args);
        // An older Cargo has no such field yet.
        if expected.get("build_directory").is_none() {
            actual.as_object_mut().unwrap().remove("build_directory");
        }
        let mut found = Vec::new();
        differences("", &expected, &actual, &mut found);
        assert!(
            found.is_empty(),
            "{args:?} (cargo | mitts)\n{}",
            found.join("\n")
        );
    }
}

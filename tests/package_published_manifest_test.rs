/*
 * Mitts Build — the Cargo.toml a package is published with (#229, #211)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! As `cargo package`: a target whose file the package leaves out is dropped from the
//! published manifest with a warning (#229), and a `path` dependency that has a `version`
//! is published as a registry dependency on that version, with a lock to match (#211).

#[path = "support/mock_registry.rs"]
mod mock_registry;

use mock_registry::{serve, version};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output};

fn mitts(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .env("CARGO_HOME", home)
        .env_remove("CARGO_REGISTRY_TOKEN")
        .args(args)
        .arg("--cache-dir")
        .arg(home.join("mitts-cache"))
        .arg("--target-dir")
        .arg(home.join("target"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The files of a `.crate` archive: (path inside the package, contents).
fn crate_files(bytes: &[u8]) -> Vec<(String, String)> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut files = Vec::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path: std::path::PathBuf = entry.path().unwrap().components().skip(1).collect();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).unwrap();
        files.push((path.to_string_lossy().replace('\\', "/"), contents));
    }
    files
}

fn file<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    &files.iter().find(|(path, _)| path == name).unwrap().1
}

fn git(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn a_bench_whose_file_is_excluded_is_dropped_from_the_published_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root = temp.path().join("feed");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("benches")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"feed\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\
         exclude = [\"benches/*\"]\n\n[[bench]]\nname = \"trades\"\nharness = false\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(root.join("benches/trades.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join(".gitignore"), "/target\n").unwrap();

    // A plain directory first, then the same project as a clean Git checkout.
    for run in ["directory", "git"] {
        if run == "git" {
            if !git(&root, &["init", "-q"]) {
                return; // no git on this machine
            }
            assert!(git(&root, &["add", "."]) && git(&root, &["commit", "-q", "-m", "init"]));
        }
        let out = mitts(&root, &home, &["package", "--offline"]);
        let stderr = text(&out.stderr);
        assert!(out.status.success(), "{run}: {stderr}");
        assert!(
            stderr.contains(
                "warning: ignoring benchmark `trades` as `benches/trades.rs` is not included in the published package"
            ),
            "{run}: {stderr}"
        );
        let bytes = std::fs::read(home.join("target/package/feed-1.0.0.crate")).unwrap();
        let files = crate_files(&bytes);
        assert!(!files.iter().any(|(path, _)| path.starts_with("benches/")));
        let published = file(&files, "Cargo.toml");
        assert!(
            !published.contains("trades") && !published.contains("[[bench]]"),
            "{published}"
        );
        assert!(file(&files, "Cargo.toml.orig").contains("[[bench]]"));
    }
}

#[test]
fn a_path_dependency_with_a_version_is_published_from_the_registry() {
    let registry = serve(vec![version("inner-sys", "0.1.2")]);
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root = temp.path().join("outer");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), registry.source_replacement()).unwrap();
    for dir in ["src", "inner-sys/src", "helper/src"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"outer\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\
         license = \"MIT\"\ndescription = \"x\"\n\n\
         [dependencies.inner-sys]\npath = \"inner-sys\"\nversion = \"0.1.2\"\n\n\
         [dev-dependencies]\nhelper = { path = \"helper\" }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn f() -> &'static str { inner_sys::hello() }\n",
    )
    .unwrap();
    for (name, version) in [("inner-sys", "0.1.2"), ("helper", "0.1.0")] {
        std::fs::write(
            root.join(name).join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        std::fs::write(
            root.join(name).join("src/lib.rs"),
            "pub fn hello() -> &'static str { \"vendored\" }\n",
        )
        .unwrap();
    }

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(&root)
        .env("CARGO_HOME", &home)
        .env("MITTS_CRATES_IO_API", &registry.url)
        .env_remove("CARGO_REGISTRY_TOKEN")
        .args(["publish", "--allow-dirty", "--token", "t", "--cache-dir"])
        .arg(home.join("mitts-cache"))
        .arg("--target-dir")
        .arg(home.join("target"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));

    let upload = registry
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT" && r.path == "/api/v1/crates/new")
        .expect("upload request");
    let json_len = u32::from_le_bytes(upload.body[..4].try_into().unwrap()) as usize;
    let metadata: serde_json::Value =
        serde_json::from_slice(&upload.body[4..4 + json_len]).unwrap();
    let deps = metadata["deps"].as_array().unwrap();
    assert_eq!(deps.len(), 1, "{metadata}");
    assert_eq!(deps[0]["name"], "inner-sys");
    assert_eq!(deps[0]["version_req"], "0.1.2");
    let crate_start = 4 + json_len + 4;
    let files = crate_files(&upload.body[crate_start..]);
    let published: toml::Table = toml::from_str(file(&files, "Cargo.toml")).unwrap();
    let inner = published["dependencies"]["inner-sys"].as_table().unwrap();
    assert_eq!(inner.get("path"), None, "{published:?}");
    assert_eq!(inner["version"].as_str(), Some("0.1.2"));
    assert!(published
        .get("dev-dependencies")
        .is_none_or(|d| d.get("helper").is_none()));
    let lock: toml::Table = toml::from_str(file(&files, "Cargo.lock")).unwrap();
    let inner_lock = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"].as_str() == Some("inner-sys"))
        .expect("inner-sys in the package lock");
    assert!(
        inner_lock
            .get("source")
            .and_then(toml::Value::as_str)
            .is_some_and(|s| s.starts_with("registry+")),
        "{inner_lock:?}"
    );
    assert!(!files.iter().any(|(path, _)| path.starts_with("inner-sys/")));
}

#[test]
fn a_path_dependency_without_a_version_is_refused_by_name() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root = temp.path().join("outer");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("local/src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"outer\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\
         [dependencies]\nlocal = { path = \"local\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    std::fs::write(
        root.join("local/Cargo.toml"),
        "[package]\nname = \"local\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("local/src/lib.rs"), "").unwrap();
    let out = mitts(&root, &home, &["package", "--no-verify", "--offline"]);
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("dependency `local` does not specify a version"),
        "{stderr}"
    );
}

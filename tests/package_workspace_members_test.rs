/*
 * Mitts Build — packaging the members of a workspace (#374, #375)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A release of a workspace whose crates depend on each other: the new versions are not in
//! the registry yet, the readme and license are at the workspace root, the version is
//! inherited, and the project's `.cargo/config.toml` is needed to build.

#[path = "support/mock_registry.rs"]
mod mock_registry;

use mock_registry::serve;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// `zz-core` <- `mid` <- `app`: alphabetical order is not dependency order.
fn project(registry: &str) -> Project {
    let temp = tempfile::tempdir().unwrap();
    let (root, home) = (temp.path().join("ws"), temp.path().join("home"));
    write(&home.join("config.toml"), registry);
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n\n\
         [workspace.package]\nversion = \"2.0.0\"\nedition = \"2021\"\nreadme = \"README.md\"\n\n\
         [workspace.dependencies]\nzz-core = { path = \"crates/zz-core\", version = \"2.0.0\" }\n",
    );
    write(&root.join("README.md"), "workspace readme\n");
    write(&root.join("LICENSE"), "license text\n");
    write(&root.join(".gitignore"), "/target\n/Cargo.lock\n");
    // `core` builds only with the variable this config sets.
    write(
        &root.join(".cargo/config.toml"),
        "[env]\nFROM_PROJECT = \"yes\"\n",
    );
    let head = "version.workspace = true\nedition.workspace = true\nreadme.workspace = true\n\
                license-file = \"../../LICENSE\"\ndescription = \"x\"\n";
    for (name, rest, code) in [
        (
            "zz-core",
            "keywords = [\"k\"]\ncategories = [\"os\"]\ndocumentation = \"https://d\"\nrust-version = \"1.70\"\n\
             [package.metadata.x]\ny = 1\n",
            "pub fn v() -> &'static str { env!(\"FROM_PROJECT\") }\n",
        ),
        (
            "mid",
            "[dependencies]\nzz-core.workspace = true\n",
            "pub fn v() -> &'static str { zz_core::v() }\n",
        ),
        (
            "app",
            "[dependencies]\nmid = { path = \"../mid\", version = \"2\" }\n\
             [dev-dependencies]\nhelper = { path = \"../helper\" }\n",
            "pub fn v() -> &'static str { mid::v() }\n",
        ),
        ("helper", "publish = false\n", ""),
    ] {
        // `rest` may continue `[package]`, so the shared keys come first.
        let manifest = format!("[package]\nname = \"{name}\"\n{head}{rest}");
        write(&root.join("crates").join(name).join("Cargo.toml"), &manifest);
        write(&root.join("crates").join(name).join("src/lib.rs"), code);
    }
    Project {
        _temp: temp,
        root,
        home,
    }
}

impl Project {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
        command
            .current_dir(&self.root)
            .env("CARGO_HOME", &self.home)
            .env_remove("CARGO_REGISTRY_TOKEN")
            .env_remove("FROM_PROJECT")
            .args(args)
            .arg("--cache-dir")
            .arg(self.home.join("mitts-cache"));
        command
    }

    fn mitts(&self, args: &[&str]) -> Output {
        let mut command = self.command(args);
        command.arg("--target-dir").arg(self.home.join("target"));
        command.output().unwrap()
    }

    fn git(&self, args: &[&str]) -> bool {
        Command::new("git")
            .current_dir(&self.root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .status()
            .is_ok_and(|status| status.success())
    }

    fn archive(&self, name: &str) -> Vec<(String, String)> {
        let path = self.home.join(format!("target/package/{name}-2.0.0.crate"));
        crate_files(&std::fs::read(path).unwrap())
    }
}

fn crate_files(bytes: &[u8]) -> Vec<(String, String)> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let entries = archive.entries().unwrap().map(|entry| {
        let mut entry = entry.unwrap();
        let path: PathBuf = entry.path().unwrap().components().skip(1).collect();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).unwrap();
        (path.to_string_lossy().replace('\\', "/"), contents)
    });
    entries.collect()
}

fn file<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    let found = files.iter().find(|(path, _)| path == name);
    &found.unwrap_or_else(|| panic!("no {name}: {files:?}")).1
}

const ALL: [&str; 4] = ["package", "--workspace", "--exclude", "helper"];

#[test]
fn unpublished_members_are_packaged_and_built_against_each_other() {
    let registry = serve(vec![]);
    let project = project(&registry.source_replacement());
    // As a clean Git checkout, where the members are below the repository root.
    if !project.git(&["init", "-q"]) {
        return;
    }
    assert!(project.git(&["add", "."]) && project.git(&["commit", "-q", "-m", "init"]));
    let out = project.mitts(&ALL);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    // Every archive was built: `zz-core` fails without the project's `[env]`.
    assert_eq!(stderr.matches("Packaged ").count(), 3, "{stderr}");

    let app = project.archive("app");
    assert_eq!(file(&app, "README.md"), "workspace readme\n");
    assert_eq!(file(&app, "LICENSE"), "license text\n");
    let manifest: toml::Table = toml::from_str(file(&app, "Cargo.toml")).unwrap();
    let package = manifest["package"].as_table().unwrap();
    assert_eq!(package["version"].as_str(), Some("2.0.0"));
    assert_eq!(package["readme"].as_str(), Some("README.md"));
    assert_eq!(package["license-file"].as_str(), Some("LICENSE"));
    assert!(!manifest.contains_key("patch"), "{manifest}");
    let vcs: serde_json::Value = serde_json::from_str(file(&app, ".cargo_vcs_info.json")).unwrap();
    assert_eq!(vcs["path_in_vcs"], "crates/app");

    // The lock names the siblings as registry packages, with the checksums of their archives.
    let lock: toml::Table = toml::from_str(file(&app, "Cargo.lock")).unwrap();
    let own = lock["package"].as_array().unwrap().iter();
    let own = own.filter(|p| p["name"].as_str() == Some("app"));
    let own: Vec<_> = own.map(|p| p["version"].as_str().unwrap()).collect();
    assert_eq!(
        own,
        ["2.0.0"],
        "the inherited version of the package itself"
    );
    for name in ["mid", "zz-core"] {
        let entry = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("no {name} in {lock}"));
        let bytes = std::fs::read(
            project
                .home
                .join(format!("target/package/{name}-2.0.0.crate")),
        )
        .unwrap();
        assert!(entry["source"].as_str().unwrap().starts_with("registry+"));
        assert_eq!(
            entry["checksum"].as_str().unwrap(),
            mitts::core::hash::Sha256::digest(&bytes)
        );
    }

    // An uncommitted change of the readme outside the member counts too.
    write(&project.root.join("README.md"), "edited\n");
    let out = project.mitts(&ALL);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("README.md"), "{stderr}");
}

#[test]
fn members_are_published_dependencies_first() {
    let registry = serve(vec![]);
    let project = project(&registry.source_replacement());
    let mut args = ALL.to_vec();
    args[0] = "publish";
    args.extend(["--allow-dirty", "--token", "t"]);
    let mut command = project.command(&args);
    command
        .env("MITTS_CRATES_IO_API", &registry.url)
        .arg("--target-dir")
        .arg(project.home.join("target"));
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let uploaded: Vec<serde_json::Value> = registry
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT" && r.path == "/api/v1/crates/new")
        .map(|r| {
            let len = u32::from_le_bytes(r.body[..4].try_into().unwrap()) as usize;
            serde_json::from_slice(&r.body[4..4 + len]).unwrap()
        })
        .collect();
    let names: Vec<_> = uploaded.iter().map(|m| m["name"].as_str()).collect();
    assert_eq!(names, [Some("zz-core"), Some("mid"), Some("app")]);
    assert_eq!(uploaded[0]["vers"], "2.0.0");
    assert_eq!(uploaded[0]["readme"], "workspace readme\n");
}

#[test]
fn a_file_of_the_same_name_in_the_package_wins_with_a_warning() {
    let registry = serve(vec![]);
    let project = project(&registry.source_replacement());
    write(&project.root.join("crates/zz-core/README.md"), "own\n");
    let out = project.mitts(&["package", "-p", "zz-core", "--no-verify"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("already a file named `README.md`"),
        "{stderr}"
    );
    let files = project.archive("zz-core");
    assert_eq!(file(&files, "README.md"), "own\n");
    let copies = files.iter().filter(|(path, _)| path == "README.md");
    assert_eq!(copies.count(), 1);
}

#[test]
fn metadata_prints_the_fields_cargo_prints() {
    let registry = serve(vec![]);
    let project = project(&registry.source_replacement());
    let out = project
        .command(&["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let package = |name: &str| {
        let packages = data["packages"].as_array().unwrap();
        packages.iter().find(|p| p["name"] == name).unwrap()
    };
    let core = package("zz-core").as_object().unwrap();
    assert_eq!(core["publish"], serde_json::Value::Null);
    assert_eq!(core["keywords"], serde_json::json!(["k"]));
    assert_eq!(core["categories"], serde_json::json!(["os"]));
    assert_eq!(core["documentation"], "https://d");
    assert_eq!(core["license_file"], "../../LICENSE");
    assert_eq!(core["rust_version"], "1.70");
    assert_eq!(core["readme"], "../../README.md");
    assert_eq!(core["metadata"], serde_json::json!({"x": {"y": 1}}));
    let helper = package("helper").as_object().unwrap();
    assert_eq!(helper["publish"], serde_json::json!([]));
    assert!(helper.contains_key("default_run"));
    assert_eq!(helper["keywords"], serde_json::json!([]));
}

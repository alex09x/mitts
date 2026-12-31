/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Version probes, workspace README inheritance and update output (#459–461).
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn mitts(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .args(args)
        .env("CARGO_HOME", dir.join("home"))
        .env("MITTS_CACHE_DIR", dir.join("cache"))
        .env("MITTS_SPARSE_INDEX_URL", "http://127.0.0.1:9")
        .env("MITTS_CRATES_IO_URL", "http://127.0.0.1:9")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_TERM_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .output()
        .unwrap()
}

fn ok(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn tool_versions_do_not_need_a_manifest() {
    let dir = tempfile::tempdir().unwrap();
    for (command, tool, flags) in [
        ("clippy", "clippy-driver", &["--version", "-V"][..]),
        ("fmt", "rustfmt", &["--version"][..]),
    ] {
        let expected = Command::new(tool)
            .arg("--version")
            .current_dir(dir.path())
            .output()
            .unwrap();
        for flag in flags {
            let out = mitts(dir.path(), &[command, flag]);
            assert_eq!(ok(&out), ok(&expected));
            assert!(!out.stdout.is_empty());
        }
    }
    assert!(!mitts(dir.path(), &["fmt", "-V"]).status.success());
    assert!(!mitts(dir.path(), &["clippy", "--", "--version"])
        .status
        .success());
}

#[test]
fn tree_reports_the_build_tools_version() {
    let dir = tempfile::tempdir().unwrap();
    let version = ok(&mitts(dir.path(), &["--version"]));
    for flag in ["-V", "--version"] {
        assert_eq!(ok(&mitts(dir.path(), &["tree", flag])), version);
    }
}

#[test]
fn the_readme_is_selected_at_the_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ws = "[workspace]\nmembers = [\"member\"]\n";
    fs::create_dir_all(root.join("member/src")).unwrap();
    fs::write(
        root.join("member/Cargo.toml"),
        "[package]\nname=\"member\"\nversion=\"0.1.0\"\nreadme.workspace=true\n",
    )
    .unwrap();
    fs::write(root.join("member/src/lib.rs"), "").unwrap();
    fs::write(root.join("member/README.md"), "local").unwrap();
    fs::write(root.join("Cargo.toml"), ws).unwrap();
    let metadata = || mitts(root, &["metadata", "--format-version", "1", "--no-deps"]);
    let check = |name: &str| {
        let json: serde_json::Value = serde_json::from_str(&ok(&metadata())).unwrap();
        assert_eq!(json["packages"][0]["readme"], format!("../{name}"));
    };
    let missing = || {
        let out = metadata();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("workspace.package.readme"));
    };
    missing();
    for name in ["README", "README.txt", "README.md"] {
        fs::write(root.join(name), "shared").unwrap();
        check(name);
    }
    fs::write(
        root.join("member/src/main.rs"),
        "fn main() { println!(\"{}\", env!(\"CARGO_PKG_README\")); }\n",
    )
    .unwrap();
    let run = mitts(root, &["run", "--offline", "-q"]);
    assert_eq!(Path::new(ok(&run).trim()), Path::new("../README.md"));
    let set = |value: &str| {
        fs::write(
            root.join("Cargo.toml"),
            format!("{ws}[workspace.package]\nreadme = {value}\n"),
        )
        .unwrap();
    };
    set("\"guide.md\"");
    check("guide.md");
    set("false");
    missing();
    fs::remove_file(root.join("README.md")).unwrap();
    set("true");
    check("README.md");
}

#[test]
fn only_the_status_label_is_colored() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"solo\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();
    let update = |extra: &[&str]| {
        let out = mitts(root, &[&["update"][..], extra].concat());
        assert!(ok(&out).is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    let colored = update(&["--color", "always"]);
    for word in ["Updating", "Locking"] {
        let line = colored.lines().find(|s| s.contains(word)).unwrap();
        let (prefix, rest) = line.split_once(word).unwrap();
        assert!(prefix.contains("\x1b["), "{line:?}");
        assert!(rest.starts_with("\x1b[0m "), "{line:?}");
    }
    for when in ["never", "auto"] {
        let plain = update(&["--color", when]);
        assert!(plain.contains("    Updating crates.io index"));
        assert!(plain.contains("     Locking 0 packages"));
        assert!(!plain.contains('\x1b'));
    }
    assert!(update(&["--color", "always", "-q"]).is_empty());
}

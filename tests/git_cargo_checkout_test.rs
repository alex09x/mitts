/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! #455: Cargo's unpacked Git tree can contain other tools' files. Only the
//! commit in the lockfile belongs under the key used for a shared build.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: PathBuf, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=test", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    checkout: PathBuf,
    sha: String,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_owned();
        let repo = root.join("repo");
        write(
            repo.join("Cargo.toml"),
            "[package]\nname='tiny'\nversion='0.1.0'\nedition='2021'\n",
        );
        write(repo.join("src/lib.rs"), "pub fn n() -> u32 { 42 }");
        write(
            repo.join("build.rs"),
            "fn main() { assert!(!std::path::Path::new(\"note.txt\").exists()); }",
        );
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "pinned"]);
        let sha = git(&repo, &["rev-parse", "HEAD"]);
        let checkout = root.join("home/git/checkouts/tiny-123").join(&sha[..7]);
        fs::create_dir_all(checkout.parent().unwrap()).unwrap();
        fs::rename(repo, &checkout).unwrap();
        write(checkout.join(".cargo-ok"), "");
        let url = "https://example.invalid/tiny";
        for name in ["first", "second"] {
            let app = root.join(name);
            write(app.join("Cargo.toml"), &format!(
                "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ntiny={{git='{url}'}}\n"));
            write(
                app.join("Cargo.lock"),
                &format!(
                "version = 3\n[[package]]\nname='demo'\nversion='0.1.0'\ndependencies=['tiny']\n\
                 [[package]]\nname='tiny'\nversion='0.1.0'\nsource='git+{url}#{sha}'\n"),
            );
            write(
                app.join("src/main.rs"),
                "fn main(){assert_eq!(tiny::n(),42);}",
            );
        }
        Self {
            _tmp: tmp,
            root,
            checkout,
            sha,
        }
    }

    fn run(&self, dir: &str, mode: &str) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
        cmd.current_dir(self.root.join(dir))
            .arg(mode)
            .env("CARGO_HOME", self.root.join("home"))
            .env("MITTS_CACHE_DIR", self.root.join("cache"))
            .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
            .env("MITTS_FAST_LOCK", "1")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUSTC_WRAPPER");
        if mode != "explain" {
            cmd.args(["--locked", "--offline"]);
        }
        let out = cmd.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(out.status.success(), "{text}");
        assert!(!text.contains("edited copy"), "{text}");
        text
    }
}

#[test]
fn unrelated_writes_do_not_taint_a_git_dependency_or_its_consumer() {
    for change in [".git/extra", "target/x/marker.json", "note.txt"] {
        let f = Fixture::new();
        write(f.checkout.join(change), "other tool");
        git(&f.checkout, &["status", "--porcelain"]);
        for mode in ["build", "check"] {
            let first = f.run("first", mode);
            assert!(first.contains("tainted=0"), "{first}");
            let second = f.run("second", mode);
            assert!(second.contains("compiled=0 cached=2 tainted=0"), "{second}");
            let again = f.run("second", mode);
            assert!(again.contains("fast_lock=1"), "{again}");
        }
        f.run("second", "explain");
        assert!(f.checkout.join(change).is_file());
    }
}

#[test]
fn submodules_are_read_at_the_committed_gitlink_offline() {
    let f = Fixture::new();
    let child = f.root.join("child");
    write(child.join("value"), "42");
    git(&child, &["init", "-q"]);
    git(&child, &["add", "."]);
    git(&child, &["commit", "-qm", "child"]);
    git(
        &f.checkout,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            child.to_str().unwrap(),
            "data",
        ],
    );
    write(
        f.checkout.join("src/lib.rs"),
        "pub fn n()->u32 { include_str!(\"../data/value\").parse().unwrap() }",
    );
    git(&f.checkout, &["add", "src/lib.rs"]);
    git(&f.checkout, &["commit", "-qm", "add gitlink"]);
    let rev = git(&f.checkout, &["rev-parse", "HEAD"]);
    let lock = f.root.join("first/Cargo.lock");
    let old = fs::read_to_string(&lock).unwrap();
    write(lock, &old.replace(&f.sha, &rev));
    write(f.checkout.join("data/value"), "999");
    fs::rename(&child, f.root.join("gone")).unwrap();
    let renamed = f.checkout.with_file_name(&rev[..7]);
    fs::rename(&f.checkout, &renamed).unwrap();
    let log = f.run("first", "build");
    assert!(log.contains("tainted=0"), "{log}");
    let app = f
        .root
        .join("first/target/debug/demo")
        .with_extension(std::env::consts::EXE_EXTENSION);
    assert!(Command::new(app).status().unwrap().success());
    assert_eq!(
        fs::read_to_string(renamed.join("data/value")).unwrap(),
        "999"
    );
}

#[test]
fn staged_files_and_another_head_never_supply_the_locked_commit() {
    for commit in [false, true] {
        let f = Fixture::new();
        let src = f.checkout.join("src/lib.rs");
        write(src.clone(), "compile_error!(\"wrong checkout\");");
        git(&f.checkout, &["add", "."]);
        if commit {
            git(&f.checkout, &["commit", "-qm", "other"]);
            assert_ne!(f.sha, git(&f.checkout, &["rev-parse", "HEAD"]));
        }
        f.run("first", "build");
        assert!(fs::read_to_string(src).unwrap().contains("wrong checkout"));
        let app = f
            .root
            .join("first/target/debug/demo")
            .with_extension(std::env::consts::EXE_EXTENSION);
        assert!(Command::new(app).status().unwrap().success());
    }
}

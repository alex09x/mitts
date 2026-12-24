/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A project beside git repositories, whose crates come from a registry on 127.0.0.1.

#![allow(dead_code)]

use super::mock_registry::Registry;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

pub struct Project {
    temp: tempfile::TempDir,
    _registry: Registry,
}

pub fn text(output: &Output) -> String {
    let (out, err) = (&output.stdout, &output.stderr);
    format!(
        "{}{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

impl Project {
    pub fn new(registry: Registry) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = Self {
            temp,
            _registry: registry,
        };
        project.write(
            "app/.cargo/config.toml",
            &project._registry.source_replacement(),
        );
        project
    }

    pub fn dir(&self) -> PathBuf {
        self.temp.path().to_path_buf()
    }

    /// `<DIR>` in `text` is the directory of everything, as in `file://<DIR>/repo`.
    pub fn write(&self, file: &str, text: &str) {
        let path = self.temp.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let dir = self.temp.path().to_string_lossy().replace('\\', "/");
        let dir = if cfg!(windows) {
            format!("/{dir}")
        } else {
            dir
        };
        fs::write(path, text.replace("<DIR>", &dir)).unwrap();
    }

    /// A package with a library whose `NAME` is its name and version.
    pub fn package(&self, dir: &str, name: &str, version: &str, rest: &str) {
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n{rest}"
        );
        self.write(&format!("{dir}/Cargo.toml"), &manifest);
        let source = format!("pub const NAME: &str = \"{name} {version}\";\n");
        self.write(&format!("{dir}/src/lib.rs"), &source);
    }

    pub fn git(&self, dir: &str, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.temp.path().join(dir))
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", text(&output));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Commits what is in `dir` and gives the commit.
    pub fn commit(&self, dir: &str) -> String {
        if !self.temp.path().join(dir).join(".git").exists() {
            self.git(dir, &["init", "-q"]);
        }
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-qm", "more"]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    pub fn mitts(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
            .current_dir(self.temp.path().join("app"))
            .env("MITTS_CACHE_DIR", self.temp.path().join("cache"))
            .env("CARGO_HOME", self.temp.path().join("cargo"))
            .env("CI", "true")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap()
    }

    pub fn succeeds(&self, args: &[&str]) -> String {
        let output = self.mitts(args);
        assert!(output.status.success(), "mitts {args:?}: {}", text(&output));
        text(&output)
    }

    pub fn lock(&self) -> String {
        fs::read_to_string(self.temp.path().join("app/Cargo.lock")).unwrap()
    }

    /// Each package of the lock as "name version: dependency, dependency", and the unused patches
    /// as "unused name version".
    pub fn locked(&self) -> Vec<String> {
        let lock: toml::Value = toml::from_str(&self.lock()).unwrap();
        let tables = |table: Option<&toml::Value>| {
            table
                .and_then(toml::Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let of = |package: &toml::Value| {
            let field = |name: &str| package[name].as_str().unwrap().to_string();
            format!("{} {}", field("name"), field("version"))
        };
        let mut all: Vec<String> = Vec::new();
        for package in tables(lock.get("package")) {
            let dependencies = tables(package.get("dependencies"));
            let names: Vec<&str> = dependencies
                .iter()
                .filter_map(toml::Value::as_str)
                .collect();
            all.push(format!("{}: {}", of(&package), names.join(", ")));
        }
        let unused = lock.get("patch").and_then(|patch| patch.get("unused"));
        all.extend(tables(unused).iter().map(|p| format!("unused {}", of(p))));
        all
    }
}

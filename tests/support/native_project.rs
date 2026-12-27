/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A project whose `foo-sys` takes `libfoo.a` from a directory outside of it.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Project {
    _temp: tempfile::TempDir,
    /// `ws` with the project, `sys` for libraries outside of it, and the cache.
    pub dir: PathBuf,
    /// `CARGO_INCREMENTAL`.
    pub incremental: &'static str,
}

impl Project {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let project = Self {
            _temp: temp,
            dir,
            incremental: "1",
        };
        for (file, text) in files {
            project.write(file, text);
        }
        project
    }

    /// `<DIR>` in `text` is the directory of the test.
    pub fn write(&self, file: &str, text: &str) {
        let path = self.dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let dir = self.dir.to_string_lossy().replace('\\', "/");
        fs::write(path, text.replace("<DIR>", &dir)).unwrap();
    }

    /// The text on stderr of a command that succeeds.
    pub fn mitts(&self, args: &[&str]) -> String {
        self.mitts_with(args, &[])
    }

    pub fn mitts_with(&self, args: &[&str], variables: &[(&str, &str)]) -> String {
        let (is_success, text) = self.try_mitts(args, variables);
        assert!(is_success, "mitts {args:?}\n{text}");
        text
    }

    /// Whether the command succeeds, and its text on stderr.
    pub fn try_mitts(&self, args: &[&str], variables: &[(&str, &str)]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
        // A test has the `OUT_DIR` of its own package, and CI sets some of the others.
        for name in [
            "CARGO_LOG",
            "CARGO_TARGET_DIR",
            "CARGO_TERM_COLOR",
            "OUT_DIR",
            "RUSTFLAGS",
            "RUST_BACKTRACE",
            "RUST_LOG",
        ] {
            command.env_remove(name);
        }
        let output = command
            .args(args)
            .current_dir(self.dir.join("ws"))
            .env("MITTS_CACHE_DIR", self.dir.join("cache"))
            // Flags for the target in the user's configuration would replace those of a test.
            .env("CARGO_HOME", self.dir.join("cargo"))
            .env("MITTS_FAST_LOCK", "1")
            .env("CARGO_INCREMENTAL", self.incremental)
            .envs(variables.iter().copied())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), text)
    }

    /// Builds the program and runs it: how many units were compiled, and what it prints.
    pub fn run(&self) -> (usize, String) {
        let compiled = compiled(&self.mitts(&["build", "-v"]));
        let app = format!("ws/target/debug/app{}", std::env::consts::EXE_SUFFIX);
        let output = Command::new(self.dir.join(app)).output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        (compiled, text.trim().to_string())
    }
}

pub fn compiled(text: &str) -> usize {
    let (_, rest) = text.split_once("[mitts::stats] compiled=").expect(text);
    rest.split(' ').next().unwrap().parse().unwrap()
}

/// `lib<name>.a` in `dir` whose function `<name>` returns `value`. `false` without a C compiler
/// whose libraries rustc takes.
pub fn static_library(dir: &Path, name: &str, value: u8) -> bool {
    if cfg!(target_env = "msvc") {
        return false;
    }
    fs::create_dir_all(dir).unwrap();
    let (source, object) = (dir.join("made.c"), dir.join("made.o"));
    fs::write(&source, format!("int {name}(void) {{ return {value}; }}\n")).unwrap();
    let cc = Command::new("cc")
        .arg("-c")
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .status();
    if !cc.is_ok_and(|status| status.success()) {
        return false;
    }
    let library = dir.join(format!("lib{name}.a"));
    let _ = fs::remove_file(&library);
    let ar = Command::new("ar")
        .arg("crs")
        .arg(&library)
        .arg(&object)
        .status();
    for file in [source, object] {
        fs::remove_file(file).unwrap();
    }
    ar.is_ok_and(|status| status.success())
}

/// Makes the package in `dir` one of a vendored registry: with the digests of its `files`.
pub fn vendored(dir: &Path, files: &[&str]) {
    let digest = |file: &&str| {
        let digest = mitts::core::hash::Sha256::digest_file(&dir.join(file)).unwrap();
        format!("\"{file}\":\"{digest}\"")
    };
    let files: Vec<String> = files.iter().map(digest).collect();
    let package = "0".repeat(64);
    let sums = format!(
        "{{\"files\":{{{}}},\"package\":\"{package}\"}}",
        files.join(",")
    );
    fs::write(dir.join(".cargo-checksum.json"), sums).unwrap();
}

pub fn manifest(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
}

/// `app` uses `mid`, which uses `foo-sys`, whose script prints `lines`.
pub fn workspace(lines: &[&str]) -> Project {
    let print = |line: &&str| format!("    println!(\"{line}\");\n");
    let script: String = lines.iter().map(print).collect();
    let app = manifest(
        "app",
        "[dependencies]\nmid = { path = \"mid\" }\n[workspace]\nmembers = [\"mid\", \"foo-sys\"]\n",
    );
    let mid = manifest(
        "mid",
        "[dependencies]\nfoo-sys = { path = \"../foo-sys\" }\n",
    );
    Project::new(&[
        ("ws/Cargo.toml", &app),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", mid::get()) }\n",
        ),
        ("ws/mid/Cargo.toml", &mid),
        (
            "ws/mid/src/lib.rs",
            "pub fn get() -> i32 { foo_sys::get() }\n",
        ),
        (
            "ws/foo-sys/Cargo.toml",
            &manifest("foo-sys", "links = \"foo\"\n"),
        ),
        ("ws/foo-sys/src/lib.rs", FOO_SYS),
        (
            "ws/foo-sys/build.rs",
            &format!("fn main() {{\n{script}}}\n"),
        ),
    ])
}

pub const FOO_SYS: &str =
    "extern \"C\" { fn foo() -> i32; }\npub fn get() -> i32 { unsafe { foo() } }\n";
pub const SEARCH: &str = "cargo:rustc-link-search=native=<DIR>/sys";
pub const STATIC: &str = "cargo:rustc-link-lib=static=foo";

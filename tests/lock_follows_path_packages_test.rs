/*
 * Mitts Build — Cargo.lock follows changes of path packages (#381)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! As Cargo: a build brings the lock up to date, and `--locked` refuses to. Everything here
//! is a path package, so no index is needed.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

fn library(root: &Path, name: &str, version: &str, dependencies: &str, code: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n{dependencies}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), code).unwrap();
}

impl Project {
    /// `app`, its own workspace root, uses the library `a` beside it and has been built.
    fn built() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        for name in ["a", "b"] {
            library(&root, name, "0.1.0", "", "pub fn f() {}\n");
        }
        let project = Self { _temp: temp, root };
        project.app(
            "0.1.0",
            "a = { path = \"../a\" }\n",
            "fn main() { a::f() }\n",
        );
        project.build(&[], true);
        assert_eq!(project.locked(), ["a 0.1.0", "app 0.1.0"]);
        project
    }

    fn app(&self, version: &str, dependencies: &str, code: &str) {
        let dir = self.root.join("app");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"{version}\"\nedition = \"2021\"\n\n\
                 [workspace]\n\n[dependencies]\n{dependencies}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("src/main.rs"), code).unwrap();
    }

    fn build(&self, extra: &[&str], succeeds: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(self.root.join("app"))
            .env("MITTS_CACHE_DIR", self.root.join("cache"))
            .args(["build", "--offline"])
            .args(extra)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert_eq!(out.status.success(), succeeds, "{text}");
        text
    }

    fn locked(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.root.join("app/Cargo.lock")).unwrap();
        let lock: toml::Table = toml::from_str(&text).unwrap();
        let packages = lock["package"].as_array().unwrap().iter();
        packages
            .map(|p| {
                let field = |key: &str| p[key].as_str().unwrap().to_string();
                format!("{} {}", field("name"), field("version"))
            })
            .collect()
    }

    /// The change just made: refused with `--locked`, then taken into the lock.
    fn updates_to(&self, expected: &[&str]) {
        let before = self.locked();
        let text = self.build(&["--locked"], false);
        assert!(text.contains("Cargo.lock"), "{text}");
        assert_eq!(self.locked(), before);
        self.build(&[], true);
        assert_eq!(self.locked(), expected);
        self.build(&["--locked"], true);
    }
}

#[test]
fn a_new_path_dependency_is_added() {
    let project = Project::built();
    project.app(
        "0.1.0",
        "a = { path = \"../a\" }\nrenamed = { path = \"../b\", package = \"b\" }\n",
        "fn main() { a::f(); renamed::f() }\n",
    );
    project.updates_to(&["a 0.1.0", "app 0.1.0", "b 0.1.0"]);
}

#[test]
fn a_path_package_that_gains_a_dependency_updates_the_lock() {
    let project = Project::built();
    library(
        &project.root,
        "a",
        "0.1.0",
        "[dependencies]\nb = { path = \"../b\" }\n",
        "pub fn f() { b::f() }\n",
    );
    project.updates_to(&["a 0.1.0", "app 0.1.0", "b 0.1.0"]);
}

#[test]
fn a_new_version_of_a_path_package_or_of_the_package_itself_updates_the_lock() {
    let project = Project::built();
    library(&project.root, "a", "0.2.0", "", "pub fn f() {}\n");
    project.updates_to(&["a 0.2.0", "app 0.1.0"]);
    project.app(
        "0.3.0",
        "a = { path = \"../a\" }\n",
        "fn main() { a::f() }\n",
    );
    project.updates_to(&["a 0.2.0", "app 0.3.0"]);
}

#[test]
fn dev_dependencies_of_a_package_outside_the_workspace_are_not_locked() {
    let project = Project::built();
    library(
        &project.root,
        "a",
        "0.1.0",
        "[dependencies]\nb = { path = \"../b\", optional = true }\n\
         [dev-dependencies]\nb = { path = \"../b\" }\nnot-anywhere = \"1\"\n",
        "pub fn f() {}\n",
    );
    project.build(&["--locked"], true);
    assert_eq!(project.locked(), ["a 0.1.0", "app 0.1.0"]);
}

#[test]
fn a_new_optional_dependency_needs_a_resolve_in_a_member_only() {
    let project = Project::built();
    let dependency = "b = { path = \"../b\", optional = true }\n";
    project.app(
        "0.1.0",
        &format!("a = {{ path = \"../a\" }}\n{dependency}"),
        "fn main() { a::f() }\n",
    );
    project.updates_to(&["a 0.1.0", "app 0.1.0", "b 0.1.0"]);
    // From a registry: the lock is refused before any index is asked.
    project.app(
        "0.1.0",
        &format!("a = {{ path = \"../a\" }}\n{dependency}not-anywhere = {{ version = \"1\", optional = true }}\n"),
        "fn main() { a::f() }\n",
    );
    project.build(&["--locked"], false);
}

#[test]
fn a_package_without_a_version_is_locked_as_zero() {
    let project = Project::built();
    for (name, dependencies) in [
        ("a", ""),
        (
            "app",
            "[workspace]\n[dependencies]\na = { path = \"../a\" }\n",
        ),
    ] {
        let manifest = format!("[package]\nname = \"{name}\"\nedition = \"2021\"\n{dependencies}");
        std::fs::write(project.root.join(name).join("Cargo.toml"), manifest).unwrap();
    }
    std::fs::remove_file(project.root.join("app/Cargo.lock")).unwrap();
    project.build(&[], true);
    assert_eq!(project.locked(), ["a 0.0.0", "app 0.0.0"]);
    project.build(&["--locked"], true);
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How build scripts are compiled and started: with the lints of a dependency capped (#424), and
//! with the toolchain's libraries where the loader finds them (#422).

#[path = "support/lock_project.rs"]
mod lock_project;
#[path = "support/mock_registry.rs"]
mod mock_registry;

use lock_project::{text, Project};
use mock_registry::serve;
use std::process::Command;

fn with_flags(project: &Project, flags: &str) -> std::process::Output {
    let dir = project.dir();
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .arg("check")
        .current_dir(dir.join("app"))
        .env("MITTS_CACHE_DIR", dir.join("cache"))
        .env("CARGO_HOME", dir.join("cargo"))
        .env("RUSTFLAGS", flags)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap()
}

#[test]
fn a_warning_in_the_script_of_a_dependency_does_not_stop_the_build() {
    let script = "fn main() {\n    let unused = 1;\n}\n";
    let project = Project::new(serve(Vec::new()));
    project.package("repo", "dep", "0.1.0", "");
    project.write("repo/build.rs", script);
    project.commit("repo");
    let dependency = "[dependencies]\ndep = { git = \"file://<DIR>/repo\" }\n";
    project.package("app", "app", "0.1.0", dependency);
    let output = with_flags(&project, "-D warnings");
    assert!(output.status.success(), "{}", text(&output));

    // One's own script is another matter.
    project.write("app/build.rs", script);
    let output = with_flags(&project, "-D warnings");
    assert!(!output.status.success() && text(&output).contains("unused"));
}

#[test]
fn a_script_linked_to_the_dynamic_libstd_starts() {
    let project = Project::new(serve(Vec::new()));
    project.package("app", "app", "0.1.0", "");
    let script = "fn main() { println!(\"cargo::rustc-env=MADE=1\"); }\n";
    project.write("app/build.rs", script);
    project.write("app/src/lib.rs", "pub const MADE: &str = env!(\"MADE\");\n");
    let output = with_flags(&project, "-C prefer-dynamic");
    assert!(output.status.success(), "{}", text(&output));
}

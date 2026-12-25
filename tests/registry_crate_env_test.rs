/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A crate of a registry reads a variable with `env!`: it is compiled again when that changes.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;

const CONFIG: &str = "[source.crates-io]\nreplace-with = \"vendored\"\n\
                      [source.vendored]\ndirectory = \"<DIR>/vendor\"\n";

/// `app` prints what `reader` has read.
fn project(reader: &str, macros: &str) -> Project {
    let manifests = [
        manifest("app", "[dependencies]\nreader = \"0.1\"\n"),
        manifest("reader", "[dependencies]\nmacros = \"0.1\"\n"),
        manifest("macros", ""),
    ];
    let main = "fn main() { println!(\"{:?}\", reader::VALUE) }\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifests[0]),
        ("ws/.cargo/config.toml", CONFIG),
        ("ws/src/main.rs", main),
        ("vendor/reader/Cargo.toml", &manifests[1]),
        ("vendor/reader/src/lib.rs", reader),
        ("vendor/macros/Cargo.toml", &manifests[2]),
        ("vendor/macros/src/lib.rs", macros),
    ]);
    for package in ["reader", "macros"] {
        let dir = project.dir.join("vendor").join(package);
        vendored(&dir, &["Cargo.toml", "src/lib.rs"]);
    }
    project
}

/// Builds with the variables set: how many units were compiled, and what `app` prints.
fn build(project: &Project, variables: &[(&str, &str)]) -> (usize, String) {
    let text = project.mitts_with(&["build", "-v"], variables);
    let app = format!("ws/target/debug/app{}", std::env::consts::EXE_SUFFIX);
    let output = std::process::Command::new(project.dir.join(app)).output();
    let printed = String::from_utf8(output.unwrap().stdout).unwrap();
    (compiled(&text), printed.trim().to_string())
}

/// `RUST_BACKTRACE` is one of the variables that are in no key by themselves.
#[test]
fn a_registry_crate_has_the_value_of_now() {
    for name in ["MY_SETTING", "RUST_BACKTRACE"] {
        let reader = format!("pub const VALUE: Option<&str> = option_env!(\"{name}\");\n");
        let project = project(&reader, "");
        let some = |value: &str| format!("Some({value:?})");
        assert_eq!(build(&project, &[]), (3, "None".into()), "{name}");
        assert_eq!(build(&project, &[(name, "one")]), (2, some("one")));
        assert_eq!(build(&project, &[(name, "one")]), (0, some("one")));
        assert_eq!(build(&project, &[(name, "two")]), (2, some("two")));
        // In a new target directory what is stored for each value is found.
        for (value, units) in [("one", 1), ("two", 1), ("three", 2)] {
            project.mitts(&["clean"]);
            let built = build(&project, &[(name, value)]);
            assert_eq!(built, (units, some(value)), "{name}");
        }
        project.mitts(&["clean"]);
        assert_eq!(build(&project, &[]), (1, "None".into()), "{name}");
    }
}

/// The text of the crate does not show that it reads something.
#[test]
fn a_macro_of_another_crate_reads_the_variable() {
    let macros =
        "#[macro_export]\nmacro_rules! setting {\n    () => { option_env!(\"MY_SETTING\") };\n}\n";
    let project = project(
        "pub const VALUE: Option<&str> = macros::setting!();\n",
        macros,
    );
    for value in ["one", "two", "one"] {
        project.mitts(&["clean"]);
        let (_, printed) = build(&project, &[("MY_SETTING", value)]);
        assert_eq!(printed, format!("Some({value:?})"));
    }
    project.mitts(&["clean"]);
    assert_eq!(build(&project, &[("MY_SETTING", "two")]).0, 1);
}

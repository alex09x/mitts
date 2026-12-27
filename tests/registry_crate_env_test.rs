/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A crate of a registry reads a variable with `env!`: it is compiled again when that changes. So
//! is one with a macro that the project has declared to read what it likes.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;

const CONFIG: &str = "[source.crates-io]\nreplace-with = \"vendored\"\n\
                      [source.vendored]\ndirectory = \"<DIR>/vendor\"\n";

/// `app` prints what `reader` has read.
fn project(reader: &str, macros: &str) -> Project {
    project_of(&[("src/lib.rs", reader)], macros)
}

fn project_of(reader: &[(&str, &str)], macros: &str) -> Project {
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
        ("vendor/macros/Cargo.toml", &manifests[2]),
        ("vendor/macros/src/lib.rs", macros),
    ]);
    let mut files = vec!["Cargo.toml"];
    for (file, text) in reader {
        project.write(&format!("vendor/reader/{file}"), text);
        files.push(file);
    }
    let vendor = project.dir.join("vendor");
    vendored(&vendor.join("reader"), &files);
    vendored(&vendor.join("macros"), &["Cargo.toml", "src/lib.rs"]);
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
    assert_eq!(with_mark(&project), ["macros", "reader"]);
    project.mitts(&["clean"]);
    assert_eq!(build(&project, &[("MY_SETTING", "two")]).0, 1);
}

/// The packages with a mark in the key. Before 0.6.11 their results were stored as if they had read
/// nothing: these are not found.
fn with_mark(project: &Project) -> Vec<&'static str> {
    let variables = [("MITTS_LOG_KEYS", "1"), ("MY_SETTING", "other")];
    let log = project.mitts_with(&["build"], &variables);
    let has_mark = |package: &&str| {
        let start = format!("[mitts::unit_key] {package}@");
        let at = log
            .find(&start)
            .unwrap_or_else(|| panic!("{package}: {log}"));
        let flags = log[at..].lines().nth(1).unwrap();
        flags.contains("USER_ENV_INPUTS=1")
    };
    let packages = ["app", "macros", "reader"].into_iter();
    packages.filter(has_mark).collect()
}

#[test]
fn an_included_file_reads_the_variable() {
    let part = "pub const VALUE: Option<&str> = option_env!(\"MY_SETTING\");\n";
    let files = [
        ("src/lib.rs", "include!(\"value.inc\");\n"),
        ("src/value.inc", part),
    ];
    let project = project_of(&files, "");
    for value in ["one", "two", "one"] {
        project.mitts(&["clean"]);
        let (_, printed) = build(&project, &[("MY_SETTING", value)]);
        assert_eq!(printed, format!("Some({value:?})"));
    }
}

/// Its dep-info is not that of a build script.
#[test]
fn a_library_may_be_called_like_a_build_script() {
    let read = "pub const VALUE: Option<&str> = option_env!(\"MY_SETTING\");\n";
    let named = "[dependencies]\nmacros = \"0.1\"\n[lib]\nname = \"build_script_build\"\n";
    let project = project(read, "");
    project.write("vendor/reader/Cargo.toml", &manifest("reader", named));
    vendored(
        &project.dir.join("vendor/reader"),
        &["Cargo.toml", "src/lib.rs"],
    );
    let main = "fn main() { println!(\"{:?}\", build_script_build::VALUE) }\n";
    project.write("ws/src/main.rs", main);
    for value in ["one", "two", "one"] {
        project.mitts(&["clean"]);
        let (_, printed) = build(&project, &[("MY_SETTING", value)]);
        assert_eq!(printed, format!("Some({value:?})"));
    }
}

/// With its spaces, whatever its name looks like, and unset is not a value.
#[test]
fn the_value_is_taken_as_it_is() {
    let values = [
        None,
        Some("__UNSET__"),
        Some(" one "),
        Some("two"),
        Some("one"),
        None,
    ];
    // Mitts sets variables with such names, but not these. (`reader` has no build script.)
    let names = [
        "MY_SETTING",
        "CARGO_PKG_CUSTOM",
        "CARGO_BIN_EXE_tool",
        "OUT_DIR",
    ];
    for name in names {
        let reader = format!("pub const VALUE: Option<&str> = option_env!(\"{name}\");\n");
        let project = project(&reader, "");
        for clean in [false, true] {
            for value in values {
                if clean {
                    project.mitts(&["clean"]);
                }
                let set: Vec<_> = value.map(|value| (name, value)).into_iter().collect();
                let (_, printed) = build(&project, &set);
                assert_eq!(printed, format!("{value:?}"), "{name}, clean: {clean}");
            }
        }
    }
}

/// The script was compiled with the variable. No other unit says so.
#[test]
fn a_build_script_that_has_read_the_variable_is_compiled_again() {
    let script = "fn main() {\n\
                      println!(\"cargo:rustc-env=VALUE={:?}\", option_env!(\"RUST_BACKTRACE\"));\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                  }\n";
    let reader = "pub const VALUE: &str = env!(\"VALUE\");\n";
    let project = project_of(&[("src/lib.rs", reader), ("build.rs", script)], "");
    for value in ["0", "1", "0"] {
        let (_, printed) = build(&project, &[("RUST_BACKTRACE", value)]);
        assert_eq!(printed, format!("{:?}", format!("Some({value:?})")));
    }
}

/// What the script has set is in the key. The variable of the same name in the environment is not
/// what the crate reads.
#[test]
fn a_variable_of_the_build_script_is_no_input() {
    let script = "fn main() {\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                      println!(\"cargo:rustc-env=MY_SETTING=script\");\n\
                  }\n";
    // Takes a while, so that `mid` is compiled with the metadata before this crate is finished.
    let many = |n| format!("pub fn f{n}(x: &str) -> String {{ format!(\"{{x}}{n}{{x:?}}\") }}\n");
    let library = (0..2000).map(many).collect::<String>();
    let library = library + "pub const VALUE: &str = env!(\"MY_SETTING\");\n";
    let project = project_of(&[("src/lib.rs", &library), ("build.rs", script)], "");
    let mid = manifest("mid", "[dependencies]\nreader = \"0.1\"\n");
    project.write("vendor/mid/Cargo.toml", &mid);
    project.write("vendor/mid/src/lib.rs", "pub use reader::VALUE;\n");
    let files = ["Cargo.toml", "src/lib.rs"];
    vendored(&project.dir.join("vendor/mid"), &files);
    let app = manifest("app", "[dependencies]\nmid = \"0.1\"\n");
    project.write("ws/Cargo.toml", &app);
    let main = "fn main() { println!(\"{:?}\", mid::VALUE) }\n";
    project.write("ws/src/main.rs", main);

    let expected = "\"script\"".to_string();
    assert_eq!(build(&project, &[]), (4, expected.clone()));
    for value in ["one", "two"] {
        project.mitts(&["clean"]);
        let built = build(&project, &[("MY_SETTING", value)]);
        assert_eq!(built, (1, expected.clone()));
    }
}

/// Rustc does not know what a procedural macro reads while it runs.
#[test]
fn a_declared_macro_may_read_how_the_program_is_run() {
    let app = manifest(
        "app",
        "[dependencies]\nmacros = { path = \"macros\" }\n[workspace]\nmembers = [\"macros\"]\n\
         [workspace.metadata.mitts]\nimpure-proc-macros = [\"macros\"]\n",
    );
    read_by_a_macro("RUST_LOG", ["info", "debug"], &app);
    read_by_a_macro("CARGO_LOG", ["info", "debug"], &app);
    read_by_a_macro("CARGO_TERM_COLOR", ["always", "never"], &app);
    // Build scripts have these from Mitts, a macro has them from whoever runs it.
    for name in ["HOST", "PROFILE", "TARGET"] {
        read_by_a_macro(name, ["one", "two"], &app);
    }
}

fn read_by_a_macro(name: &str, values: [&str; 2], app: &str) {
    let level = "extern crate proc_macro;\n\
                 #[proc_macro]\n\
                 pub fn level(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n\
                     format!(\"{:?}\", std::env::var(\"RUST_LOG\").unwrap_or_default()).parse().unwrap()\n\
                 }\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", app),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", macros::level!()) }\n",
        ),
        (
            "ws/macros/Cargo.toml",
            &manifest("macros", "[lib]\nproc-macro = true\n"),
        ),
        ("ws/macros/src/lib.rs", &level.replace("RUST_LOG", name)),
    ]);
    assert_eq!(build(&project, &[]).1, "");
    for value in [values[0], values[1], values[0]] {
        assert_eq!(build(&project, &[(name, value)]).1, value, "{name}");
    }
    assert_eq!(build(&project, &[]).1, "");
}

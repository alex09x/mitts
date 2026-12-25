/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

/// What is found in a package with these files.
fn found(files: &[(&str, &str)]) -> Found {
    let temp = tempfile::tempdir().unwrap();
    for (file, text) in files {
        let path = temp.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    look(
        temp.path(),
        files.iter().any(|(file, _)| *file == "build.rs"),
    )
}

const LIBRARY: &str = "src/lib.rs";

#[test]
fn a_source_that_reads_a_variable_is_noticed() {
    let reads = |file: &str, text: &str| found(&[(file, text)]).reads;
    assert!(reads("src/a.rs", "const A: &str = env!(\"DEFMT_LOG\");"));
    assert!(reads("src/x/a.rs", "f(option_env!(\"CI\"))"));
    assert!(reads("src/a.rs", "env!(concat!(\"A\", \"B\"))"));
    assert!(reads("src/a.rs", "option_env!(\"CARGO_PKG_CUSTOM\")"));
    assert!(!reads("src/a.rs", "env!(\"CARGO_PKG_VERSION\")"));
    assert!(!reads(
        "src/a.rs",
        "// env!(\"HOME\")\nstd::env::var(\"HOME\")"
    ));
    assert!(!reads("tests/a.rs", "env!(\"HOME\")"));
    // Without a script of its own it gets that of whoever has started Mitts.
    let generated = (LIBRARY, "include!(concat!(env!(\"OUT_DIR\"), \"/a.rs\"))");
    assert!(found(&[generated]).reads);
    let script = ("build.rs", "fn main() {}");
    assert_eq!(found(&[generated, script]), Found::default());
}

#[test]
fn a_package_that_only_looks_like_it_is_noticed_too() {
    let read = "option_env!(\"MY_SETTING\")";
    for files in [
        &[(LIBRARY, "include!(\"a.inc\");"), ("src/a.inc", read)][..],
        &[
            (LIBRARY, "#[path = \"../tests/a.rs\"]\nmod a;"),
            ("tests/a.rs", read),
        ],
        &[(LIBRARY, "quote(\"env ! (\\\"A\\\")\")")],
        &[(LIBRARY, "use std::option_env as setting;\nsetting!(\"A\");")],
        &[(
            LIBRARY,
            "use std::{env as e, fmt};\nconst A: &str = e!(\"A\");",
        )],
        &[("build.rs", "write(\"const A: &str = env!(\\\"A\\\");\")")],
    ] {
        let found = found(files);
        assert!(found.may_read && !found.reads, "{files:?}");
    }
    for files in [
        &[(LIBRARY, "use std::env as e;\ne::var(\"A\")")][..],
        &[(LIBRARY, "dotenv!(\"A\"); f(env!(\"CARGO_PKG_NAME\"))")],
        &[(LIBRARY, "fn f() {}"), ("src/a.inc", read)],
        &[
            (LIBRARY, "#[path = \"b.rs\"]\nmod a;"),
            ("tests/a.rs", read),
        ],
        &[("build.rs", "write(\"env!(\\\"CARGO_PKG_NAME\\\")\")")],
    ] {
        assert_eq!(found(files), Found::default(), "{files:?}");
    }
}

#[test]
fn macros_may_be_used_in_other_crates() {
    let read = "option_env!(\"DEFMT_LOG\")";
    let constant = format!("const A: Option<&str> = {read};");
    let macros = format!("macro_rules! a {{ () => {{ {read} }} }}");
    let proc_macro = ("Cargo.toml", "[lib]\nproc-macro = true\n");
    let library = ("Cargo.toml", "[lib]\nproc-macro = false\n");
    let include = (LIBRARY, "include!(\"a.inc\");");
    for (files, in_macros) in [
        (&[library, (LIBRARY, &constant)][..], false),
        (&[proc_macro, (LIBRARY, &constant)], true),
        (&[proc_macro, (LIBRARY, "Ident::new(\"env\", span)")], true),
        (&[(LIBRARY, &macros)], true),
        (&[include, ("src/a.inc", &macros)], true),
        (&[include, ("src/a.inc", &constant)], false),
        (&[(LIBRARY, "pub use std::option_env as setting;")], true),
        (&[(LIBRARY, "pub use std::env as setting;")], true),
        (&[("build.rs", &macros)], false),
    ] {
        assert_eq!(found(files).in_macros, in_macros, "{files:?}");
    }
}

#[test]
fn what_was_found_has_a_number() {
    for number in 0..8 {
        let found = Found::from_number(&number.to_string()).unwrap();
        assert_eq!(found.number(), number);
    }
    assert_eq!(Found::from_number("8"), None);
    assert_eq!(Found::from_number("x"), None);
}

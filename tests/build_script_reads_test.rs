/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A build script prints the same whatever is in the native library it names or in the files it
//! watches. A program got the old library out of the cache after somebody had built a new one.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;
use std::fs;

#[test]
fn a_new_static_library_gets_into_the_program() {
    for lines in [
        // Watched, as a careful script does it.
        [SEARCH, STATIC, "cargo:rerun-if-changed=<DIR>/sys/libfoo.a"],
        // Cargo does not notice in these two.
        [SEARCH, STATIC, "cargo:rerun-if-changed=build.rs"],
        [
            SEARCH,
            "cargo:rustc-link-lib=static:-bundle=foo",
            "cargo:rerun-if-env-changed=FOO_DIR",
        ],
    ] {
        let project = workspace(&lines);
        let library = |value| static_library(&project.dir.join("sys"), "foo", value);
        if !library(1) {
            eprintln!("no C compiler; skipping");
            return;
        }
        assert_eq!(project.run(), (3, "1".to_string()), "{lines:?}");
        assert_eq!(project.run(), (0, "1".to_string()), "{lines:?}");
        library(2);
        assert_eq!(project.run(), (3, "2".to_string()), "{lines:?}");
        assert_eq!(project.run(), (0, "2".to_string()), "{lines:?}");

        // The library is gone, but it is in the program that was made with it.
        let source = "// Edited.\nfn main() { println!(\"{}\", mid::get()) }\n";
        fs::remove_dir_all(project.dir.join("sys")).unwrap();
        if lines[1] == STATIC && lines[2].ends_with("build.rs") {
            assert_eq!(project.run(), (0, "2".to_string()));
            project.write("ws/src/main.rs", source);
            assert_eq!(project.run(), (1, "2".to_string()));
        }
        library(3);
        assert_eq!(project.run().1, "3", "{lines:?}");
    }
}

#[test]
fn a_check_does_not_read_a_library() {
    let project = workspace(&[SEARCH, STATIC, "cargo:rerun-if-changed=build.rs"]);
    for (value, units) in [(1, 3), (2, 0)] {
        if !static_library(&project.dir.join("sys"), "foo", value) {
            eprintln!("no C compiler; skipping");
            return;
        }
        assert_eq!(compiled(&project.mitts(&["check", "-v"])), units);
    }
}

/// A crate of a registry is in the shared cache, which `mitts clean` leaves alone.
#[test]
fn a_crate_in_the_cache_has_the_library_it_was_compiled_with() {
    let script = format!("fn main() {{ println!(\"{SEARCH}\\n{STATIC}\"); }}\n");
    let config = "[source.crates-io]\nreplace-with = \"vendored\"\n\
                  [source.vendored]\ndirectory = \"<DIR>/vendor\"\n";
    let project = Project::new(&[
        (
            "ws/Cargo.toml",
            &manifest("app", "[dependencies]\nfoo-sys = \"0.1\"\n"),
        ),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", foo_sys::get()) }\n",
        ),
        ("ws/.cargo/config.toml", config),
        (
            "vendor/foo-sys/Cargo.toml",
            &manifest("foo-sys", "links = \"foo\"\n"),
        ),
        ("vendor/foo-sys/src/lib.rs", FOO_SYS),
        ("vendor/foo-sys/build.rs", &script),
    ]);
    vendored(
        &project.dir.join("vendor/foo-sys"),
        &["Cargo.toml", "src/lib.rs", "build.rs"],
    );

    for value in [1, 2, 1] {
        if !static_library(&project.dir.join("sys"), "foo", value) {
            eprintln!("no C compiler; skipping");
            return;
        }
        project.mitts(&["clean"]);
        assert_eq!(project.run().1, value.to_string());
    }
    // The first one is still there.
    project.mitts(&["clean"]);
    assert_eq!(project.run(), (1, "1".to_string()));
}

/// `sqlx migrate build-script` writes such a script: the macro cannot say what it reads.
#[test]
fn a_file_the_script_watches_may_be_read_by_a_macro() {
    for incremental in ["1", "0"] {
        read_by_a_macro(incremental);
    }
}

fn read_by_a_macro(incremental: &'static str) {
    let script = "fn main() { println!(\"cargo:rerun-if-changed=migrations\"); }\n";
    let read = "use proc_macro::TokenStream;\n\
                #[proc_macro]\n\
                pub fn value(_: TokenStream) -> TokenStream {\n\
                let dir = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap();\n\
                let text = std::fs::read_to_string(dir + \"/migrations/1.sql\").unwrap();\n\
                format!(\"{:?}\", text.trim()).parse().unwrap() }\n";
    let app = manifest(
        "app",
        "[dependencies]\nread = { path = \"read\" }\n[workspace]\nmembers = [\"read\"]\n",
    );
    let mut project = Project::new(&[
        ("ws/Cargo.toml", &app),
        ("ws/build.rs", script),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", read::value!()) }\n",
        ),
        ("ws/migrations/1.sql", "one\n"),
        (
            "ws/read/Cargo.toml",
            &manifest("read", "[lib]\nproc-macro = true\n"),
        ),
        ("ws/read/src/lib.rs", read),
    ]);
    project.incremental = incremental;
    assert_eq!(project.run(), (2, "one".to_string()));
    project.write("ws/migrations/1.sql", "two\n");
    assert_eq!(project.run(), (1, "two".to_string()));

    // Another script that says the same is no reason to compile the program again.
    project.write("ws/build.rs", &format!("// Edited.\n{script}"));
    assert_eq!(project.run(), (0, "two".to_string()));

    // Nor is a file whose use shows in the output, which here stays the same.
    let more = script.replace(
        "changed=",
        "changed=notes.md\\ncargo:rustc-cfg=noted\\ncargo:rerun-if-changed=",
    );
    let check = "fn main() { println!(\"cargo:rustc-check-cfg=cfg(noted)\"); ";
    project.write("ws/build.rs", &more.replace("fn main() { ", check));
    project.write("ws/notes.md", "one\n");
    assert_eq!(project.run().0, 1);
    project.write("ws/notes.md", "two\n");
    assert_eq!(project.run().0, 0);
}

/// It is not among the sources of the project, which are looked at first.
#[test]
fn a_part_of_the_script_may_lie_beside_the_project() {
    let script = "include!(\"../shared.rs\");\n\
                  fn main() {\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                      println!(\"cargo:rustc-env=VALUE={VALUE}\");\n\
                  }\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifest("app", "")),
        ("ws/build.rs", script),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", env!(\"VALUE\")) }\n",
        ),
    ]);
    for value in ["one", "two"] {
        let shared = format!("const VALUE: &str = {value:?};\n");
        project.write("shared.rs", &shared);
        assert_eq!(project.run(), (1, value.to_string()));
    }
}

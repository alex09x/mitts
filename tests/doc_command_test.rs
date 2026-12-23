/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts doc` documents what `cargo doc` documents (#402, #405): `doc = false` was ignored, and
//! a proc-macro crate with `use proc_macro::TokenStream` stopped the whole command.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn package(root: &Path, name: &str, rest: &str) {
    write(
        root,
        &format!("{name}/Cargo.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}"),
    );
}

fn run(tool: &str, root: &Path, args: &[&str]) -> (Output, String) {
    let output = Command::new(tool)
        .args(args)
        .current_dir(root)
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("CARGO_TERM_COLOR")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    (output, text)
}

const MITTS: &str = env!("CARGO_BIN_EXE_mitts");

/// One target of each kind that is documented, or not, for its own reason.
fn workspace(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"hidden\", \"below\", \"seen\", \"tool\", \"derive\", \"script\", \"twin\"]\nresolver = \"2\"\n",
    );
    package(
        root,
        "app",
        "\n[dependencies]\nhidden = { path = \"../hidden\" }\nseen = { path = \"../seen\" }\nderive = { path = \"../derive\" }\n\n\
         [build-dependencies]\nscript = { path = \"../script\" }\n",
    );
    write(
        root,
        "app/src/lib.rs",
        "pub fn a() { hidden::h(); seen::s(); derive::nothing!() }\n",
    );
    write(root, "app/build.rs", "fn main() { script::run() }\n");
    package(
        root,
        "hidden",
        "\n[lib]\ndoc = false\n\n[dependencies]\nbelow = { path = \"../below\" }\n",
    );
    write(root, "hidden/src/lib.rs", "pub fn h() { below::b() }\n");
    package(root, "below", "");
    write(root, "below/src/lib.rs", "pub fn b() {}\n");
    package(root, "seen", "");
    write(root, "seen/src/lib.rs", "pub fn s() {}\n");
    package(root, "derive", "\n[lib]\nproc-macro = true\n");
    write(
        root,
        "derive/src/lib.rs",
        "use proc_macro::TokenStream;\n#[proc_macro]\npub fn nothing(input: TokenStream) -> TokenStream { input }\n",
    );
    package(root, "script", "");
    write(root, "script/src/lib.rs", "pub fn run() {}\n");
    package(
        root,
        "tool",
        "\n[[bin]]\nname = \"shown-bin\"\npath = \"src/shown.rs\"\n\n\
         [[bin]]\nname = \"hidden-bin\"\npath = \"src/hidden.rs\"\ndoc = false\n\n\
         [[example]]\nname = \"ex\"\ndoc = true\n\n[[example]]\nname = \"other\"\n",
    );
    for file in [
        "src/shown.rs",
        "src/hidden.rs",
        "examples/ex.rs",
        "examples/other.rs",
    ] {
        write(
            root,
            &format!("tool/{file}"),
            "//! A program.\nfn main() {}\n",
        );
    }
    package(root, "twin", "");
    write(root, "twin/src/lib.rs", "//! The library.\n");
    write(root, "twin/src/main.rs", "//! The program.\nfn main() {}\n");
}

/// The crates under `target/doc`, and which of the two `twin` is.
fn documented(root: &Path) -> BTreeSet<String> {
    let mut crates: BTreeSet<String> = fs::read_dir(root.join("target/doc"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("index.html").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "src")
        .collect();
    let twin = fs::read_to_string(root.join("target/doc/twin/index.html")).unwrap_or_default();
    if twin.contains("The program.") {
        crates.insert("twin is the program".to_string());
    }
    crates
}

#[test]
fn the_same_crates_are_documented_as_with_cargo() {
    let cargo = std::env::var("REFERENCE_CARGO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "cargo".to_string());
    if !Command::new(&cargo)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must provide cargo as the reference"
        );
        eprintln!("skipped: cargo is not on PATH");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (theirs, ours) = (temp.path().join("c"), temp.path().join("m"));
    workspace(&theirs);
    workspace(&ours);
    for args in [
        &["doc"][..],
        &["doc", "--no-deps"],
        &["doc", "-p", "app"],
        &["doc", "-p", "app", "--no-deps"],
        &["doc", "-p", "hidden"],
        &["doc", "-p", "hidden", "--lib"],
        &["doc", "-p", "tool"],
        &["doc", "-p", "tool", "--bins"],
        &["doc", "-p", "tool", "--bin", "hidden-bin"],
        &["doc", "-p", "tool", "--examples"],
        &["doc", "-p", "twin"],
        &["doc", "-p", "twin", "--bins"],
        &["rustdoc", "-p", "app"],
        &[
            "rustdoc",
            "-p",
            "tool",
            "--bin",
            "shown-bin",
            "--",
            "--cfg",
            "x",
        ],
    ] {
        for (tool, root) in [(cargo.as_str(), &theirs), (MITTS, &ours)] {
            let _ = fs::remove_dir_all(root.join("target/doc"));
            let (output, text) = run(tool, root, args);
            assert!(output.status.success(), "{tool} {args:?}\n{text}");
        }
        assert_eq!(documented(&ours), documented(&theirs), "{args:?}");
    }
}

/// An example or test with the library's name was documented without the library.
#[test]
fn a_target_named_like_the_library_links_to_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let deny = "\n[lints.rustdoc]\nbroken_intra_doc_links = \"deny\"\n";
    package(root, "demo", &format!("{deny}\n[workspace]\n"));
    write(root, "demo/src/lib.rs", "pub fn f() {}\n");
    let text = "//! Calls [`demo::f`].\nfn main() { ::demo::f() }\n";
    write(root, "demo/examples/demo.rs", text);
    write(root, "demo/src/main.rs", text);
    for target in ["--example", "--bin"] {
        let args = ["doc", "--no-deps", target, "demo"];
        let (output, text) = run(MITTS, &root.join("demo"), &args);
        assert!(output.status.success(), "{args:?}\n{text}");
    }
}

#[test]
fn lints_warnings_and_failures_of_rustdoc_reach_the_user() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let manifest = |level: &str| {
        write(
            root,
            "Cargo.toml",
            &format!(
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n\
                 [lints.rustdoc]\nbroken_intra_doc_links = \"{level}\"\n"
            ),
        );
    };
    write(root, "src/lib.rs", "//! See [`Missing`].\n");
    manifest("warn");
    // The second run finds the pages up to date and repeats the warning, as Cargo does.
    for _ in 0..2 {
        let (output, text) = run(MITTS, root, &["doc"]);
        assert!(output.status.success(), "{text}");
        let warning = "warning: unresolved link to `Missing`";
        assert_eq!(text.matches(warning).count(), 1, "{text}");
    }
    manifest("deny");
    let (output, text) = run(MITTS, root, &["doc"]);
    assert_eq!(output.status.code(), Some(101), "{text}");
    assert!(
        text.contains("error: unresolved link to `Missing`"),
        "{text}"
    );
    assert!(text.contains("error: could not document `demo`"), "{text}");
}

#[test]
fn the_newest_of_two_versions_is_documented_and_nothing_cannot_be_opened() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    write(
        &root,
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ndoc = false\n\n[workspace]\n\n\
         [dependencies]\nnew = { package = \"dup\", path = \"../new\" }\nold = { package = \"dup\", path = \"../old\" }\n",
    );
    write(&root, "src/lib.rs", "pub fn f() { new::f(); old::f() }\n");
    for (dir, version) in [("new", "0.10.0"), ("old", "0.9.0")] {
        write(
            &temp.path().join(dir),
            "Cargo.toml",
            &format!("[package]\nname = \"dup\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        );
        write(&temp.path().join(dir), "src/lib.rs", "pub fn f() {}\n");
    }
    let (output, text) = run(MITTS, &root, &["doc", "--open"]);
    assert_eq!(output.status.code(), Some(101), "{text}");
    assert!(text.contains("no documentation generated"), "{text}");

    let (output, text) = run(MITTS, &root, &["doc", "--lib"]);
    assert!(output.status.success(), "{text}");
    let page = fs::read_to_string(root.join("target/doc/dup/index.html")).unwrap();
    assert!(page.contains("0.10.0") && !page.contains("0.9.0"), "{text}");
}

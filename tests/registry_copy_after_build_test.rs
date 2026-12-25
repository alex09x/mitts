/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Somebody edits a crate in `$CARGO_HOME/registry/src` after the project was built with it.
//! Cargo does not notice until it has to compile the crate again.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn write(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// `helper` as Cargo unpacks it, with the marker last.
fn unpack(root: &Path) -> PathBuf {
    let copy = "cargo-home/registry/src/index.crates.io-1949cf8c6b5b557f/helper-0.1.0";
    let dir = root.join(copy);
    let _ = fs::remove_dir_all(&dir);
    let manifest = "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    write(dir.join("Cargo.toml"), manifest);
    write(dir.join("src/lib.rs"), "pub const VALUE: &str = \"one\";\n");
    std::thread::sleep(Duration::from_millis(30));
    fs::write(dir.join(".cargo-ok"), "{\"v\":1}").unwrap();
    std::thread::sleep(Duration::from_millis(30));
    dir
}

/// Builds `app` after an edit of it and runs it.
fn run(root: &Path, args: &[&str], flags: &str) -> String {
    let main = root.join("app/src/main.rs");
    let text = fs::read_to_string(&main).unwrap();
    fs::write(main, format!("{text}// Edited.\n")).unwrap();
    mitts(root, &[&["build", "--offline"], args].concat(), flags);
    let target = args.last().unwrap_or(&"target");
    let app = root.join("app").join(target).join("debug/app");
    let app = app.with_extension(std::env::consts::EXE_EXTENSION);
    let output = Command::new(app).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// `app` of `manifest`, whose lockfile has `helper`.
fn project(root: &Path, manifest: &str, main: &str) {
    let package = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let sum = "0".repeat(64);
    let lock = format!(
        "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"helper\"]\n\n\
         [[package]]\nname = \"helper\"\nversion = \"0.1.0\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{sum}\"\n"
    );
    write(root.join("app/Cargo.toml"), &format!("{package}{manifest}"));
    write(root.join("app/Cargo.lock"), &lock);
    write(root.join("app/src/main.rs"), main);
}

fn mitts(root: &Path, args: &[&str], flags: &str) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
    for name in [
        "CARGO_TARGET_DIR",
        "RUSTC_WRAPPER",
        "CARGO_ENCODED_RUSTFLAGS",
    ] {
        command.env_remove(name);
    }
    let output = command
        .args(args)
        .current_dir(root.join("app"))
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("RUSTFLAGS", flags)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "mitts {args:?}\n{text}");
}

#[test]
fn an_edited_crate_is_used_when_it_is_compiled_and_never_stored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let copy = unpack(root);
    let main = "fn main() { println!(\"{}\", helper::VALUE) }
";
    project(
        root,
        "[dependencies]
helper = \"0.1.0\"
",
        main,
    );
    assert_eq!(run(root, &[], ""), "one");

    let edit = "pub const VALUE: &str = \"two\";\n";
    fs::write(copy.join("src/lib.rs"), edit).unwrap();
    // The crate is compiled already.
    assert_eq!(run(root, &[], ""), "one");
    // Now it is compiled again, from the files that are there.
    assert_eq!(run(root, &[], "--cfg other"), "two");
    // So it is in a new target directory and after `clean`.
    assert_eq!(run(root, &["--target-dir", "second"], ""), "two");
    mitts(root, &["clean", "-p", "helper"], "");
    assert_eq!(run(root, &[], ""), "two");

    // The published crate does not get what was compiled from the edited one.
    unpack(root);
    for (target, flags) in [("third", "--cfg other"), ("fourth", "")] {
        assert_eq!(
            run(root, &["--target-dir", target], flags),
            "one",
            "{target}"
        );
    }
}

/// `mitts build` plans with the crate and `mitts test` is the first that needs it.
#[test]
fn a_crate_that_was_edited_before_its_first_use_is_the_edited_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let copy = unpack(root);
    let manifest = "[dev-dependencies]
helper = \"0.1.0\"
";
    project(
        root,
        manifest,
        "fn main() {}
",
    );
    let expects = |value: &str| {
        let test = format!(
            "#[test]
fn value() {{ assert_eq!(helper::VALUE, {value:?}) }}
"
        );
        write(root.join("app/tests/value.rs"), &test);
    };
    // The published crate is in the cache.
    expects("one");
    mitts(root, &["test", "--offline", "--target-dir", "other"], "");
    expects("two");
    for _ in 0..2 {
        assert_eq!(run(root, &[], ""), "");
    }
    let record = root.join("app/target/.mitts-registry-copies");
    let record = fs::read_to_string(record).unwrap();
    let is_unused = |line: &str| line.starts_with("0 ") && line.ends_with("helper-0.1.0");
    assert!(record.lines().any(is_unused), "{record}");

    fs::write(
        copy.join("src/lib.rs"),
        "pub const VALUE: &str = \"two\";
",
    )
    .unwrap();
    mitts(root, &["test", "--offline"], "");
    unpack(root);
    expects("one");
    mitts(root, &["test", "--offline", "--target-dir", "new"], "");
}

/// The script of the edited crate runs for the first time with a feature. What it makes of the
/// edited files is not what the published crate makes.
#[test]
fn what_the_script_of_an_edited_crate_makes_is_not_stored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let unpack = || {
        let copy = unpack(root);
        fs::remove_file(copy.join(".cargo-ok")).unwrap();
        let manifest = fs::read_to_string(copy.join("Cargo.toml")).unwrap();
        write(
            copy.join("Cargo.toml"),
            &format!("{manifest}[features]\nextra = []\n"),
        );
        write(copy.join("src/data.txt"), "one");
        write(
            copy.join("src/lib.rs"),
            "pub const VALUE: &str = env!(\"VALUE\");\n",
        );
        let script = "fn main() {\n\
                          let text = std::fs::read_to_string(\"src/data.txt\").unwrap();\n\
                          println!(\"cargo:rerun-if-changed=src/data.txt\");\n\
                          println!(\"cargo:rustc-env=VALUE={text}\");\n\
                      }\n";
        write(copy.join("build.rs"), script);
        std::thread::sleep(Duration::from_millis(30));
        fs::write(copy.join(".cargo-ok"), "{\"v\":1}").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        copy
    };
    let copy = unpack();
    let manifest = "[features]\nextra = [\"helper/extra\"]\n[dependencies]\nhelper = \"0.1.0\"\n";
    let main = "fn main() { println!(\"{}\", helper::VALUE) }\n";
    project(root, manifest, main);
    assert_eq!(run(root, &[], ""), "one");

    fs::write(copy.join("src/data.txt"), "two").unwrap();
    let extra = ["--features", "extra", "--target-dir", "target"];
    // The second time the files of the crate are its key.
    for _ in 0..2 {
        assert_eq!(run(root, &extra, ""), "two");
    }
    unpack();
    let other = ["--features", "extra", "--target-dir", "other"];
    assert_eq!(run(root, &other, ""), "one");
}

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
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
                    [dependencies]\nhelper = \"0.1.0\"\n";
    let sum = "0".repeat(64);
    let lock = format!(
        "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"helper\"]\n\n\
         [[package]]\nname = \"helper\"\nversion = \"0.1.0\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{sum}\"\n"
    );
    write(root.join("app/Cargo.toml"), manifest);
    write(root.join("app/Cargo.lock"), &lock);
    let main = "fn main() { println!(\"{}\", helper::VALUE) }\n";
    write(root.join("app/src/main.rs"), main);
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

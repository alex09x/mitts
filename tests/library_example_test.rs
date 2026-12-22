/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An example with `crate-type = ["cdylib"]` is a library (#401). Mitts compiled it as a program,
//! so without a `main` neither `mitts build --examples` nor `mitts test` worked in rusqlite or
//! redis-module.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn package(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"ext\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n\
         [[example]]\nname = \"my-plug\"\ncrate-type = [\"cdylib\", \"staticlib\"]\n\n\
         [[example]]\nname = \"part\"\ncrate-type = [\"lib\"]\n\n\
         [[example]]\nname = \"checked\"\ncrate-type = [\"cdylib\"]\ntest = true\n",
    );
    write(root, "src/lib.rs", "pub fn answer() -> i32 { 42 }\n");
    let plug = "#[no_mangle]\npub extern \"C\" fn plug() -> i32 { ext::answer() }\n";
    write(root, "examples/my-plug.rs", plug);
    write(
        root,
        "examples/part.rs",
        "pub fn part() -> i32 { ext::answer() }\n",
    );
    write(
        root,
        "examples/checked.rs",
        &format!("{plug}#[test]\nfn it_plugs() {{ assert_eq!(plug(), 42) }}\n"),
    );
    write(
        root,
        "examples/plain.rs",
        "fn main() { println!(\"{}\", ext::answer()) }\n",
    );
}

fn mitts(root: &Path, args: &[&str]) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output, text)
}

fn succeeds(root: &Path, args: &[&str]) -> String {
    let (output, text) = mitts(root, args);
    assert!(output.status.success(), "{args:?}\n{text}");
    text
}

/// The names in a directory of examples, without what only one platform has beside them.
fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            ![".d", ".pdb", ".dSYM"]
                .iter()
                .any(|end| name.ends_with(end))
        })
        .collect()
}

fn set(names: &[String]) -> BTreeSet<String> {
    names.iter().cloned().collect()
}

/// `my_plug` as a dynamic and as a static library, and `checked` as a dynamic one.
fn libraries() -> [String; 3] {
    let dynamic = |name: &str| {
        format!(
            "{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )
    };
    let archive = match cfg!(target_env = "msvc") {
        true => "my_plug.lib",
        false => "libmy_plug.a",
    };
    [dynamic("my_plug"), archive.to_string(), dynamic("checked")]
}

#[test]
fn examples_that_are_libraries_build_under_their_plain_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    package(root);
    let examples = root.join("target/debug/examples");
    let [plug, archive, checked] = libraries();
    let program = format!("plain{}", std::env::consts::EXE_SUFFIX);

    succeeds(root, &["build", "--example", "my-plug"]);
    assert_eq!(names(&examples), set(&[plug.clone(), archive.clone()]));

    succeeds(root, &["build", "--examples"]);
    let all = set(&[
        plug.clone(),
        archive.clone(),
        checked.clone(),
        "libpart.rlib".to_string(),
        program.clone(),
    ]);
    assert_eq!(names(&examples), all);

    // What someone removed comes back, from the cache and without the fast build lock too.
    for lock in ["1", "0"] {
        fs::remove_file(examples.join(&plug)).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["build", "--examples"])
            .current_dir(root)
            .env("MITTS_CACHE_DIR", root.join("cache"))
            .env("MITTS_FAST_LOCK", lock)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(text.contains("compiled=0"), "{text}");
        assert!(examples.join(&plug).is_file(), "lock {lock}\n{text}");
    }

    // An edit reaches the library.
    let before = fs::read(examples.join(&plug)).unwrap();
    write(root, "src/lib.rs", "pub fn answer() -> i32 { 4242 }\n");
    succeeds(root, &["build", "--examples"]);
    assert_ne!(fs::read(examples.join(&plug)).unwrap(), before);

    for command in ["check", "clippy"] {
        succeeds(root, &[command, "--examples"]);
    }
    let out = root.join("out");
    succeeds(
        root,
        &[
            "build",
            "--examples",
            "--artifact-dir",
            "out",
            "-Z",
            "unstable-options",
        ],
    );
    assert!(names(&out).is_superset(&set(&[plug, archive, program])));
}

#[test]
fn a_test_run_builds_them_and_runs_those_that_are_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    package(root);
    let text = succeeds(root, &["test"]);
    assert!(text.contains("it_plugs ... ok"), "{text}");
    let built = names(&root.join("target/debug/examples"));
    let [plug, archive, _] = libraries();
    assert!(
        built.contains(&plug) && built.contains(&archive),
        "{built:?}"
    );

    let (output, text) = mitts(root, &["run", "--example", "my-plug"]);
    assert_eq!(output.status.code(), Some(101), "{text}");
    assert!(
        text.contains("example target `my-plug` is a library and cannot be executed"),
        "{text}"
    );
    assert!(succeeds(root, &["run", "-q", "--example", "plain"]).contains("42"));
}

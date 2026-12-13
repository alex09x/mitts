/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 293: with `MITTS_SHARE_WORKSPACE_CRATES=1`, a library whose only
//! `env!("CARGO_MANIFEST_DIR")` sits in a `#[cfg(test)]` module is reused by a second
//! checkout, since the plain library never compiles that read. Its unit-test binary does
//! compile it and stays keyed on each checkout's path; a reader outside `cfg(test)` still
//! keys the library on the path.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// Two checkouts `a` and `b` of one package; `files` go into each.
fn checkouts(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for copy in ["a", "b"] {
        let root = dir.path().join(copy);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"pathprobe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        for (rel, text) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
    dir
}

/// Runs `mitts <args>` in checkout `copy` with the shared cache; the `compiled=` count.
fn compiled(dir: &Path, copy: &str, args: &[&str]) -> usize {
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(args)
        .args(["--offline", "--cache-dir"])
        .arg(dir.join("cache"))
        .current_dir(dir.join(copy))
        .env("CARGO_HOME", dir.join("cargo-home"))
        .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    stderr
        .lines()
        .filter_map(|l| l.split("compiled=").nth(1))
        .filter_map(|rest| rest.split_whitespace().next()?.parse().ok())
        .next_back()
        .unwrap_or_else(|| panic!("no stats line:\n{stderr}"))
}

const READS_ROOT: &str = "pub const ROOT: &str = env!(\"CARGO_MANIFEST_DIR\");\n";

#[test]
fn a_test_only_read_lets_a_second_checkout_reuse_the_library() {
    let d = checkouts(&[
        (
            "src/lib.rs",
            "pub fn answer() -> u32 { 42 }\n#[cfg(test)]\nmod tests;\n",
        ),
        ("src/tests.rs", READS_ROOT),
    ]);
    assert_eq!(compiled(d.path(), "a", &["build", "--lib"]), 1);
    assert_eq!(
        compiled(d.path(), "b", &["build", "--lib"]),
        0,
        "the plain library never compiles the cfg(test) read"
    );

    // The unit-test binary compiles the read: each checkout builds its own (a shared
    // entry would make the second run compile nothing).
    assert!(compiled(d.path(), "a", &["test", "--lib", "--no-run"]) >= 1);
    assert!(
        compiled(d.path(), "b", &["test", "--lib", "--no-run"]) >= 1,
        "the unit tests read the checkout path and stay keyed on it"
    );
}

/// Issue 297 (Mailcraft): reads behind `#[cfg(test)] #[path = "x_tests.rs"] mod x_tests;`
/// and inside an inline `#[cfg(test)] mod tests { }` are test-only too.
#[test]
fn path_and_inline_test_modules_let_a_second_checkout_reuse_the_library() {
    let d = checkouts(&[
        ("src/lib.rs", "pub mod browser;\npub mod theme;\n"),
        (
            "src/browser.rs",
            "pub fn open() {}\n#[cfg(test)]\n#[path = \"browser_tests.rs\"]\nmod browser_tests;\n",
        ),
        ("src/browser_tests.rs", READS_ROOT),
        (
            "src/theme.rs",
            "pub fn dark() -> bool { true }\n#[cfg(test)]\nmod tests {\n    \
             const ROOT: &str = env!(\"CARGO_MANIFEST_DIR\");\n}\n",
        ),
    ]);
    assert_eq!(compiled(d.path(), "a", &["build", "--lib"]), 1);
    assert_eq!(compiled(d.path(), "b", &["build", "--lib"]), 0);
}

/// Issue 297 (Mailcraft): a `build.rs` reading the manifest dir locks the build script
/// alone; the library, which never compiles `build.rs`, is reused by a second checkout.
#[test]
fn a_build_script_read_lets_a_second_checkout_reuse_the_library() {
    let d = checkouts(&[
        (
            "build.rs",
            "fn main() {\n    let dir = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\"));\n    \
             assert!(dir.join(\"Cargo.toml\").is_file());\n}\n",
        ),
        ("src/lib.rs", "pub fn answer() -> u32 { 42 }\n"),
    ]);
    let first = compiled(d.path(), "a", &["build", "--lib"]);
    let second = compiled(d.path(), "b", &["build", "--lib"]);
    assert_eq!(
        second,
        first - 1,
        "only the build script recompiles in the second checkout"
    );
}

/// The other side: a build script that writes the checkout path into generated code still
/// gives each checkout its own library, and the second one sees its own path.
#[test]
fn a_build_script_that_generates_the_path_keeps_the_library_per_checkout() {
    let d = checkouts(&[
        (
            "build.rs",
            "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
             let code = format!(\"pub const ROOT: &str = {:?};\", env!(\"CARGO_MANIFEST_DIR\"));\n    \
             std::fs::write(std::path::Path::new(&out).join(\"gen.rs\"), code).unwrap();\n}\n",
        ),
        (
            "src/lib.rs",
            "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n",
        ),
        (
            "examples/show.rs",
            "fn main() { println!(\"{}\", pathprobe::ROOT); }\n",
        ),
    ]);
    assert!(compiled(d.path(), "a", &["build", "--lib"]) >= 1);
    assert!(
        compiled(d.path(), "b", &["build", "--lib"]) >= 1,
        "generated code differs per checkout"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["run", "-q", "--example", "show", "--offline", "--cache-dir"])
        .arg(d.path().join("cache"))
        .current_dir(d.path().join("b"))
        .env("CARGO_HOME", d.path().join("cargo-home"))
        .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
        .env_remove("MITTS_CACHE_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8_lossy(&out.stdout);
    // The second checkout's own directory, `\b` on Windows.
    let printed = printed.trim();
    assert!(
        printed.ends_with("/b") || printed.ends_with("\\b"),
        "{printed}"
    );
}

#[test]
fn a_read_outside_cfg_test_still_keys_the_library_on_the_path() {
    let d = checkouts(&[
        (
            "src/lib.rs",
            "pub fn answer() -> u32 { 42 }\npub mod paths;\n",
        ),
        ("src/paths.rs", READS_ROOT),
    ]);
    assert_eq!(compiled(d.path(), "a", &["build", "--lib"]), 1);
    assert_eq!(compiled(d.path(), "b", &["build", "--lib"]), 1);
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Test executables run in Cargo's order: packages by name, and in each the library's unit
//! tests, the binaries', then the integration tests by name; doctests last, by package. They ran
//! by file name, so a broken unit test showed only after the integration tests before it (#395).

use std::fs;
use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn test_executables_run_in_cargos_order() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
    };
    write(
        &root,
        "Cargo.toml",
        &format!(
            "{}\n[workspace]\nmembers = [\"a\", \"ab\"]\n",
            package("zed")
        ),
    );
    write(&root, "a/Cargo.toml", &package("a"));
    write(&root, "ab/Cargo.toml", &package("a-b"));
    let test = "#[test]\nfn t() {}\n";
    for file in ["src/lib.rs", "a/src/lib.rs", "ab/src/lib.rs"] {
        write(&root, file, test);
    }
    for file in ["tests/alpha.rs", "tests/zeta.rs", "a/tests/one.rs"] {
        write(&root, file, test);
    }
    for file in ["src/main.rs", "src/bin/aa.rs", "src/bin/zz.rs"] {
        write(&root, file, &format!("fn main() {{}}\n{test}"));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(&root)
        .args(["test", "--workspace", "--offline", "--cache-dir"])
        .arg(temp.path().join("cache"))
        .env_remove("MITTS_CACHE_DIR")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    let after = |prefix: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.trim().strip_prefix(prefix))
            .map(|rest| rest.rsplit(['/', '\\']).next().unwrap())
            .map(|name| name.trim_end_matches(".exe").to_string())
            .collect()
    };
    let expected = [
        "a-a_unit_test",
        "a-one",
        "a-b-a_b_unit_test",
        "zed-zed_unit_test",
        "zed-aa_bin_test",
        "zed-zed_bin_test",
        "zed-zz_bin_test",
        "zed-alpha",
        "zed-zeta",
    ];
    assert_eq!(after("Running "), expected, "{text}");
    assert_eq!(after("Doc-tests "), ["a", "a_b", "zed"], "{text}");
}

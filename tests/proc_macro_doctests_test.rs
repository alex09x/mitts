/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts test` runs the doctests of a proc-macro library, as `cargo test` does. A
//! proc-macro is built for the host only, and Mitts planned doctests for target libraries:
//! tracing-attributes' 30 and tokio-macros' 39 doctests did not run.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn the_doctests_of_a_proc_macro_crate_run() {
    let cache = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"pm\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lib]\nproc-macro = true\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "use proc_macro::TokenStream;\n\n\
         /// ```\n/// assert_eq!(pm::double!(21), 42);\n/// ```\n\
         #[proc_macro]\npub fn double(input: TokenStream) -> TokenStream {\n    \
         format!(\"({input}) * 2\").parse().unwrap()\n}\n",
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["test", "--manifest-path"])
        .arg(dir.path().join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(cache.path())
        .env("CI", "true")
        .env_remove("MITTS_CACHE_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("run mitts");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("Doc-tests pm") && text.contains("1 passed"),
        "the proc-macro's doctest runs and passes:\n{text}"
    );
}

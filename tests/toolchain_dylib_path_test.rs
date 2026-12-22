/*
 * Mitts Build — programs that load the toolchain's own dynamic libraries (#376)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! With `-C prefer-dynamic` a program needs std's dynamic library, which is in the target's
//! libdir and on Windows also in the toolchain's `bin`. `mitts test` and `mitts run` put
//! both on the search path.

use std::process::Command;

#[test]
fn a_program_linked_to_the_dynamic_std_runs_and_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("dynamic");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"dynamic\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".cargo/config.toml"),
        "[build]\nrustflags = [\"-C\", \"prefer-dynamic\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"ran with the dynamic std\"); }\n\
         #[test]\nfn works() {}\n",
    )
    .unwrap();
    // The test process may itself have the toolchain on PATH, which would hide the defect.
    // The proxies in `.cargo/bin` stay: they start the compiler.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::env::split_paths(&path)
            .filter(|dir| !dir.components().any(|c| c.as_os_str() == "toolchains")),
    )
    .unwrap();
    for (command, expected) in [("run", "ran with the dynamic std"), ("test", "1 passed")] {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&root)
            .env("PATH", &path)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("DYLD_FALLBACK_LIBRARY_PATH")
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .arg(command)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{command}: {stdout}\n{stderr}");
        assert!(stdout.contains(expected), "{command}: {stdout}\n{stderr}");
    }
}

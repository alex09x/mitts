/*
 * Mitts Build — a build script's result belongs to the C compiler it ran with (#378)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One cache, two systems whose C compilers differ: the second must not get the objects of
//! the first. The systems are two directories in PATH, each with its own `cc`.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// A `cc` that reports `version` and otherwise is the real one.
fn compiler(dir: &Path, version: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("cc"))
        .find(|cc| cc.is_file())
        .expect("a C compiler");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'cc (Test) {version}'; exit 0; }}\nexec {} \"$@\"\n",
        real.display()
    );
    let cc = dir.join("cc");
    std::fs::write(&cc, script).unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn another_compiler_runs_the_script_again_and_the_same_one_does_not() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("native");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"native\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let runs = temp.path().join("runs");
    std::fs::write(
        root.join("build.rs"),
        format!(
            "use std::io::Write;\nfn main() {{\n\
             println!(\"cargo:rerun-if-changed=build.rs\");\n\
             let out = std::process::Command::new(\"cc\").arg(\"--version\").output().unwrap();\n\
             let out = String::from_utf8(out.stdout).unwrap();\n\
             println!(\"cargo:rustc-env=COMPILED_BY={{}}\", out.trim());\n\
             let mut log = std::fs::OpenOptions::new().create(true).append(true).open({:?}).unwrap();\n\
             writeln!(log, \"run\").unwrap();\n}}\n",
            runs
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"{}\", env!(\"COMPILED_BY\")); }\n",
    )
    .unwrap();
    for version in ["11.4.0", "13.3.0"] {
        compiler(&temp.path().join(version), version);
    }
    // A target directory of its own each time, so only the shared cache can be reused.
    for (step, version, expected_runs) in
        [("a", "13.3.0", 1), ("b", "13.3.0", 1), ("c", "11.4.0", 2)]
    {
        let path = std::env::var_os("PATH").unwrap();
        let mut dirs = vec![temp.path().join(version)];
        dirs.extend(std::env::split_paths(&path));
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&root)
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
            .env_remove("CC")
            .env_remove("CXX")
            .args(["run", "--target-dir"])
            .arg(temp.path().join(format!("target-{step}")))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{step}: {stdout}\n{stderr}");
        assert!(
            stdout.contains(&format!("cc (Test) {version}")),
            "{step}: {stdout}\n{stderr}"
        );
        let count = std::fs::read_to_string(&runs).unwrap().lines().count();
        assert_eq!(count, expected_runs, "{step}: {stderr}");
    }
}

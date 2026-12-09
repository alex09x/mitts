/*
 * Mitts Link — Clang response file integration on macOS
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn checked(command: &mut Command) -> Output {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

#[test]
fn links_nested_response_files_with_literal_spaces_and_hashes() {
    let directory = PathBuf::from(
        String::from_utf8(
            checked(Command::new("mktemp").args(["-d", "/tmp/mitts-response.XXXXXX"])).stdout,
        )
        .unwrap()
        .trim(),
    );
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let temporary = Temp(directory);
    let directory = &temporary.0;
    fs::write(directory.join("main.c"), "int main(void) { return 0; }\n").unwrap();
    checked(Command::new("clang").current_dir(directory).args([
        "-c",
        "main.c",
        "-o",
        "input # one.o",
    ]));
    let sdk = checked(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]));
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    fs::write(directory.join("inner file.rsp"), "'input # one.o'\n").unwrap();
    fs::write(
        directory.join("outer.rsp"),
        format!(
            "-arch arm64 -syslibroot \"{}\" -lSystem\n\"@inner file.rsp\" -o \"my app\"\n",
            sdk.trim()
        ),
    )
    .unwrap();
    let mut linker = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
    linker
        .current_dir(directory)
        .args(["--macho-arm64", "@outer.rsp"]);
    checked(&mut linker);
    checked(&mut Command::new(directory.join("my app")));
    let original = fs::read(directory.join("my app")).unwrap();

    fs::copy(
        directory.join("input # one.o"),
        directory.join("@literal.o"),
    )
    .unwrap();
    let mut positional = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
    checked(positional.current_dir(directory).args([
        "--macho-arm64",
        "-syslibroot",
        sdk.trim(),
        "-lSystem",
        "-o",
        "after-dash",
        "--",
        "@literal.o",
    ]));
    checked(&mut Command::new(directory.join("after-dash")));

    fs::write(directory.join("inner file.rsp"), "@outer.rsp\n").unwrap();
    let error = linker.output().unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("recursive reference"));
    assert_eq!(fs::read(directory.join("my app")).unwrap(), original);

    let mut dylib = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
    dylib.current_dir(directory).args([
        "--macho-arm64",
        "-dylib",
        "-syslibroot",
        sdk.trim(),
        "-lSystem",
        "input # one.o",
    ]);
    checked(dylib.args([
        "-install_name",
        "@custom/direct.dylib",
        "-o",
        "direct.dylib",
    ]));
    fs::write(
        directory.join("rpath"),
        "-install_name @loader_path/from-response.dylib -o from-response.dylib\n",
    )
    .unwrap();
    let mut from_response = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
    checked(from_response.current_dir(directory).args([
        "--macho-arm64",
        "-dylib",
        "-syslibroot",
        sdk.trim(),
        "-lSystem",
        "input # one.o",
        "@rpath",
    ]));
    for (file, install_name) in [
        ("direct.dylib", "@custom/direct.dylib"),
        ("from-response.dylib", "@loader_path/from-response.dylib"),
    ] {
        let result = checked(
            Command::new("otool")
                .current_dir(directory)
                .args(["-D", file]),
        );
        let names = String::from_utf8(result.stdout).unwrap();
        assert!(
            names.lines().any(|line| line.trim() == install_name),
            "{names}"
        );
    }
}

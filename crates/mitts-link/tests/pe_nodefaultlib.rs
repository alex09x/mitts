/*
 * Mitts Link — Windows default-library selection
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn nodefaultlib_suppresses_only_automatic_library_searches() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-nodefaultlib-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n xorl %eax, %eax\n ret\n.section .drectve,\"yn\"\n.ascii \" /DEFAULTLIB:Missing.LIB\"\n").unwrap();
    let compiled = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    for (flag, expected) in [
        (None, false),
        (Some("/NODEFAULTLIB"), true),
        (Some("/nodefaultlib:missing"), true),
        (Some("/nodefaultlib:other.lib"), false),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        cmd.arg("--coff-x64")
            .arg(format!("/out:{}", dir.join("test.exe").display()))
            .arg(&object);
        if let Some(flag) = flag {
            cmd.arg(flag);
        }
        let result = cmd.output().unwrap();
        assert_eq!(result.status.success(), expected, "{flag:?}: {result:?}");
    }
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/NODEFAULTLIB"])
        .arg(format!("/out:{}", dir.join("test.exe").display()))
        .arg(&object)
        .arg(dir.join("Missing.LIB"))
        .output()
        .unwrap();
    assert!(
        !result.status.success(),
        "explicit input must not be suppressed"
    );
    fs::remove_dir_all(dir).unwrap();
}

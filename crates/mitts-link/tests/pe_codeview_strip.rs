/*
 * Mitts Link — CodeView input handling
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn codeview_is_excluded_from_release_images_and_debug_is_explicitly_refused() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-cv-strip-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("unique_codeview_source.c");
    let object = dir.join("main.obj");
    fs::write(&source, "int mainCRTStartup(void) { return 42; }\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug:none", "/opt:ref"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    assert!(!bytes
        .windows(b"unique_codeview_source.c".len())
        .any(|window| window == b"unique_codeview_source.c"));
    let result = Command::new("wine")
        .arg(&exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let debug_exe = dir.join("debug.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/out:{}", debug_exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("PDB debug output is not yet supported"),
        "{result:?}"
    );
    assert!(!debug_exe.exists());
    fs::remove_dir_all(dir).unwrap();
}

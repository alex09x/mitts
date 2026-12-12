/*
 * Mitts Link — COFF archive selection
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn archive_index_follows_transitive_references_and_original_order() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-order-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut objects = Vec::new();
    for (name, source) in [
        ("entry", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call first\n addq $40, %rsp\n ret\n"),
        ("first", ".text\n.globl first\nfirst:\n subq $40, %rsp\n call answer\n addq $40, %rsp\n ret\n"),
        ("answer", ".text\n.globl answer\nanswer:\n movl $42, %eax\n ret\n"),
        ("duplicate", ".text\n.globl answer\nanswer:\n movl $99, %eax\n ret\n"),
    ] {
        let source_path = dir.join(format!("{name}.s"));
        let object = dir.join(format!("{name}.obj"));
        fs::write(&source_path, source).unwrap();
        let result = Command::new("clang").args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source_path).arg("-o").arg(&object).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        objects.push(object);
    }
    let lib = dir.join("members.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&lib)
        .args(&objects[1..])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&objects[0])
        .arg(lib)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

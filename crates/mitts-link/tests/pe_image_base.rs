/*
 * Mitts Link — synthetic PE image-base symbol
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn image_base_points_to_the_loaded_pe_header() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-base-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n movq pointer(%rip), %rax\n cmpw $0x5a4d, (%rax)\n sete %al\n movzbl %al, %eax\n ret\n.data\npointer:\n .quad __ImageBase\n.section .debug$S,\"dr\"\n.long 4\n.long 0xf1\n.long 6\n.secrel32 __ImageBase\n.secidx __ImageBase\n.p2align 2\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/include:__ImageBase", "/opt:ref"])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

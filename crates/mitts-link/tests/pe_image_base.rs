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

#[cfg(target_os = "linux")]
#[test]
fn stack_option_sets_pe_reserve_and_commit() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-stack-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(
        &input,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n",
    )
    .unwrap();
    let compiled = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let exe = dir.join("test.exe");
    let linked = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/stack:8000000,16384"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(linked.status.success(), "{linked:?}");
    let data = fs::read(&exe).unwrap();
    let pe = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
    let optional = pe + 24;
    assert_eq!(
        u64::from_le_bytes(data[optional + 72..optional + 80].try_into().unwrap()),
        8_000_000
    );
    assert_eq!(
        u64::from_le_bytes(data[optional + 80..optional + 88].try_into().unwrap()),
        16_384
    );
    let invalid = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/stack:broken"])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    fs::remove_dir_all(dir).unwrap();
}

/*
 * Mitts Link — COFF section merge directives
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn accepts_equivalent_merges_and_rejects_incompatible_ones() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-merge-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n xorl %eax, %eax\n ret\n.section .rtc$AA,\"dr\"\n.ascii \"rtc-marker\"\n.section .drectve,\"yn\"\n.ascii \" /MERGE:.rtc=.rdata\"\n").unwrap();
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
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let rdata = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(sections)
        .find(|header| &header[..6] == b".rdata")
        .unwrap();
    let at = u32::from_le_bytes(rdata[20..24].try_into().unwrap()) as usize;
    let len = u32::from_le_bytes(rdata[8..12].try_into().unwrap()) as usize;
    assert!(bytes[at..at + len]
        .windows(10)
        .any(|window| window == b"rtc-marker"));
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.rtc=.text"])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("conflicting COFF merges"));
    let input = dir.join("incompatible.s");
    let object = dir.join("incompatible.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .rtc$AA,\"dw\"\n.byte 1\n.section .drectve,\"yn\"\n.ascii \" /MERGE:.rtc=.rdata\"\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr)
        .contains("section attributes require different output"));
    fs::remove_dir_all(dir).unwrap();
}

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
    assert_ne!(
        u32::from_le_bytes(rdata[36..40].try_into().unwrap()) & 0x80000000,
        0
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn merges_writable_data_into_executable_text_with_destination_flags() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-merge-text-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n movl value(%rip), %eax\n ret\n.data\n.globl value\nvalue:\n .long 42\n").unwrap();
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
        .args(["--coff-x64", "/merge:.data=.tmp", "/merge:.tmp=.text"])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let headers = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(sections)
        .collect::<Vec<_>>();
    assert_eq!(
        headers
            .iter()
            .filter(|header| &header[..5] == b".text")
            .count(),
        1
    );
    assert!(headers.iter().all(|header| &header[..5] != b".data"));
    let text = headers
        .iter()
        .find(|header| &header[..5] == b".text")
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(text[36..40].try_into().unwrap()) & 0x80000000,
        0
    );
    let result = Command::new("wine")
        .arg(exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.a=.b", "/merge:.b=.a"])
        .arg(format!("/out:{}", dir.join("bad.exe").display()))
        .arg(dir.join("main.obj"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cyclic COFF /MERGE"));
    fs::remove_dir_all(dir).unwrap();
}

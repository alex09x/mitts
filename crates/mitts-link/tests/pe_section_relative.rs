/*
 * Mitts Link — section-relative COFF relocations
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn section_relative_relocation_can_target_the_end_of_a_section() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-secrel-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.data\n.space 4096\n.globl end_marker\nend_marker:\n.bss\n.space 8\n.section .rdata,\"dr\"\n.secrel32 end_marker\n.secidx end_marker\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(exe).unwrap();
    let count = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let headers = &bytes[0x188..].as_chunks::<40>().0[..count];
    let rdata = headers
        .iter()
        .find(|header| &header[..6] == b".rdata")
        .unwrap();
    let data_section = headers
        .iter()
        .position(|header| &header[..5] == b".data")
        .unwrap();
    let bss = headers
        .iter()
        .find(|header| &header[..4] == b".bss")
        .unwrap();
    let data_rva = u32::from_le_bytes(headers[data_section][12..16].try_into().unwrap());
    assert_eq!(
        u32::from_le_bytes(bss[12..16].try_into().unwrap()),
        data_rva + 4096
    );
    let offset = u32::from_le_bytes(rdata[20..24].try_into().unwrap()) as usize;
    assert_eq!(
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
        4096
    );
    assert_eq!(
        u16::from_le_bytes(bytes[offset + 4..offset + 6].try_into().unwrap()),
        (data_section + 1) as u16
    );
    fs::remove_dir_all(dir).unwrap();
}

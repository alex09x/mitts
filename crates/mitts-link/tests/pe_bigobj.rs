/*
 * Mitts Link — large COFF object handling
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn links_bigobj_with_high_section_number_directly_and_from_archive() {
    use std::{fs, process::Command};
    const SECTIONS: usize = 65537;
    let dir = std::env::temp_dir().join(format!("mitts-bigobj-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let data_at = 56 + 40 * SECTIONS;
    let code = [0xb8, 42, 0, 0, 0, 0xc3];
    let symbols_at = data_at + code.len();
    let mut bytes = vec![0u8; symbols_at];
    bytes[2..4].copy_from_slice(&0xffffu16.to_le_bytes());
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    bytes[6..8].copy_from_slice(&0x8664u16.to_le_bytes());
    bytes[12..28].copy_from_slice(&[
        0xc7, 0xa1, 0xba, 0xd1, 0xee, 0xba, 0xa9, 0x4b, 0xaf, 0x20, 0xfa, 0xf6, 0x6a, 0xa4, 0xdc,
        0xb8,
    ]);
    bytes[44..48].copy_from_slice(&(SECTIONS as u32).to_le_bytes());
    bytes[48..52].copy_from_slice(&(symbols_at as u32).to_le_bytes());
    bytes[52..56].copy_from_slice(&((SECTIONS + 1) as u32).to_le_bytes());
    for index in 0..SECTIONS {
        let at = 56 + 40 * index;
        bytes[at..at + 5].copy_from_slice(b".text");
        bytes[at + 36..at + 40].copy_from_slice(&0x60000020u32.to_le_bytes());
    }
    let last = 56 + 40 * (SECTIONS - 1);
    bytes[last + 16..last + 20].copy_from_slice(&(code.len() as u32).to_le_bytes());
    bytes[last + 20..last + 24].copy_from_slice(&(data_at as u32).to_le_bytes());
    bytes[data_at..symbols_at].copy_from_slice(&code);
    for index in 0..SECTIONS {
        bytes.extend(*b".text\0\0\0");
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(((index + 1) as i32).to_le_bytes());
        bytes.extend([0, 0, 3, 0]);
    }
    bytes.extend([0, 0, 0, 0, 4, 0, 0, 0]);
    bytes.extend(0u32.to_le_bytes());
    bytes.extend((SECTIONS as i32).to_le_bytes());
    bytes.extend([0, 0, 2, 0]);
    let name = b"mainCRTStartup\0";
    bytes.extend(((4 + name.len()) as u32).to_le_bytes());
    bytes.extend(name);
    let object = dir.join("large.obj");
    fs::write(&object, bytes).unwrap();
    let lib = dir.join("large.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&lib)
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    for input in [&object, &lib] {
        let exe = dir.join("test.exe");
        let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
            .arg("--coff-x64")
            .arg(format!("/out:{}", exe.display()))
            .arg(input)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let result = Command::new("wine")
            .arg(exe)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(42), "{result:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn links_ordinary_coff_with_section_number_above_signed_16_bit_range() {
    use std::{fs, process::Command};
    const SECTIONS: usize = 32769;
    let dir = std::env::temp_dir().join(format!("mitts-coff-high-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let data_at = 20 + 40 * SECTIONS;
    let code = [0xb8, 42, 0, 0, 0, 0xc3];
    let symbols_at = data_at + code.len();
    let mut bytes = vec![0u8; symbols_at];
    bytes[0..2].copy_from_slice(&0x8664u16.to_le_bytes());
    bytes[2..4].copy_from_slice(&(SECTIONS as u16).to_le_bytes());
    bytes[8..12].copy_from_slice(&(symbols_at as u32).to_le_bytes());
    bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
    for index in 0..SECTIONS {
        let at = 20 + 40 * index;
        bytes[at..at + 5].copy_from_slice(b".text");
        bytes[at + 36..at + 40].copy_from_slice(&0x60000020u32.to_le_bytes());
    }
    let last = 20 + 40 * (SECTIONS - 1);
    bytes[last + 16..last + 20].copy_from_slice(&(code.len() as u32).to_le_bytes());
    bytes[last + 20..last + 24].copy_from_slice(&(data_at as u32).to_le_bytes());
    bytes[data_at..symbols_at].copy_from_slice(&code);
    bytes.extend([0, 0, 0, 0, 4, 0, 0, 0]);
    bytes.extend(0u32.to_le_bytes());
    bytes.extend((SECTIONS as u16).to_le_bytes());
    bytes.extend([0, 0, 2, 0]);
    let name = b"mainCRTStartup\0";
    bytes.extend(((4 + name.len()) as u32).to_le_bytes());
    bytes.extend(name);
    let object = dir.join("high.obj");
    fs::write(&object, bytes).unwrap();
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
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
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

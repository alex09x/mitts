/*
 * Mitts Link — COFF extended relocation counts
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn links_normal_limit_and_extended_relocation_tables() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-coff-relocs-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (count, overflow) in [(65535usize, false), (65536, true)] {
        let code = [0xb8, 42, 0, 0, 0, 0xc3];
        let data_at = 100 + code.len();
        let reloc_at = data_at + count * 8;
        let sym_at = reloc_at + (count + usize::from(overflow)) * 10;
        let mut bytes = vec![0u8; sym_at];
        bytes[0..2].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&2u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&(sym_at as u32).to_le_bytes());
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes[20..25].copy_from_slice(b".text");
        bytes[36..40].copy_from_slice(&(code.len() as u32).to_le_bytes());
        bytes[40..44].copy_from_slice(&100u32.to_le_bytes());
        bytes[56..60].copy_from_slice(&0x60000020u32.to_le_bytes());
        bytes[60..65].copy_from_slice(b".data");
        bytes[76..80].copy_from_slice(&((count * 8) as u32).to_le_bytes());
        bytes[80..84].copy_from_slice(&(data_at as u32).to_le_bytes());
        bytes[84..88].copy_from_slice(&(reloc_at as u32).to_le_bytes());
        bytes[92..94].copy_from_slice(&u16::MAX.to_le_bytes());
        let flags = 0xc0000040u32 | if overflow { 0x01000000 } else { 0 };
        bytes[96..100].copy_from_slice(&flags.to_le_bytes());
        bytes[100..data_at].copy_from_slice(&code);
        if overflow {
            bytes[reloc_at..reloc_at + 4].copy_from_slice(&((count + 1) as u32).to_le_bytes());
        }
        for index in 0..count {
            let at = reloc_at + (index + usize::from(overflow)) * 10;
            bytes[at..at + 4].copy_from_slice(&((index * 8) as u32).to_le_bytes());
            bytes[at + 8..at + 10].copy_from_slice(&1u16.to_le_bytes());
        }
        bytes.extend([0, 0, 0, 0, 4, 0, 0, 0]);
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(1i16.to_le_bytes());
        bytes.extend([0, 0, 2, 0]);
        let name = b"mainCRTStartup\0";
        bytes.extend(((4 + name.len()) as u32).to_le_bytes());
        bytes.extend(name);
        let object = dir.join("input.obj");
        fs::write(&object, &bytes).unwrap();
        let exe = dir.join("test.exe");
        let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
            .arg("--coff-x64")
            .arg(format!("/out:{}", exe.display()))
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let image = fs::read(&exe).unwrap();
        let sections = u16::from_le_bytes(image[0x86..0x88].try_into().unwrap()) as usize;
        let data = image[0x188..]
            .as_chunks::<40>()
            .0
            .iter()
            .take(sections)
            .find(|header| &header[..5] == b".data")
            .unwrap();
        let at = u32::from_le_bytes(data[20..24].try_into().unwrap()) as usize;
        for offset in [0, (count - 1) * 8] {
            assert_eq!(
                u64::from_le_bytes(image[at + offset..at + offset + 8].try_into().unwrap()),
                0x140001000
            );
        }
        let result = Command::new("wine")
            .arg(exe)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(42), "{result:?}");
        if overflow {
            bytes[reloc_at..reloc_at + 4].copy_from_slice(&4u32.to_le_bytes());
            fs::write(&object, bytes).unwrap();
            let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
                .arg("--coff-x64")
                .arg(format!("/out:{}", dir.join("bad.exe").display()))
                .arg(object)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert!(String::from_utf8_lossy(&result.stderr)
                .contains("invalid extended COFF relocation marker"));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

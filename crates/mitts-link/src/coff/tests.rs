/*
 * Mitts Build — COFF input parser tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::Object;

fn object() -> Vec<u8> {
    let mut data = vec![0u8; 108];
    data[0..2].copy_from_slice(&0x8664u16.to_le_bytes());
    data[2..4].copy_from_slice(&1u16.to_le_bytes());
    data[8..12].copy_from_slice(&74u32.to_le_bytes());
    data[12..16].copy_from_slice(&1u32.to_le_bytes());
    data[20..25].copy_from_slice(b".text");
    data[36..40].copy_from_slice(&4u32.to_le_bytes());
    data[40..44].copy_from_slice(&60u32.to_le_bytes());
    data[44..48].copy_from_slice(&64u32.to_le_bytes());
    data[52..54].copy_from_slice(&1u16.to_le_bytes());
    data[56..60].copy_from_slice(&0x6000_0020u32.to_le_bytes());
    data[60..64].copy_from_slice(&[0x90, 0x90, 0x90, 0xc3]);
    data[72..74].copy_from_slice(&4u16.to_le_bytes());
    data[74..78].copy_from_slice(b"main");
    data[86..88].copy_from_slice(&1i16.to_le_bytes());
    data[90] = 2;
    data[92..96].copy_from_slice(&16u32.to_le_bytes());
    data[96..108].copy_from_slice(b"hello_world\0");
    data
}

#[test]
fn reads_sections_symbols_and_relocations() {
    let data = object();
    let parsed = Object::parse(&data).unwrap();
    let section = &parsed.sections[0];
    assert_eq!(section.name, b".text");
    assert_eq!(section.data, &[0x90, 0x90, 0x90, 0xc3]);
    assert_eq!(section.characteristics, 0x6000_0020);
    assert_eq!(section.relocations[0].offset, 0);
    assert_eq!(section.relocations[0].symbol, 0);
    assert_eq!(section.relocations[0].kind, 4);
    let symbol = parsed.symbols[0].as_ref().unwrap();
    assert_eq!(symbol.name, b"main");
    assert_eq!(symbol.value, 0);
    assert_eq!(symbol.section, 1);
    assert_eq!(symbol.storage_class, 2);
}

#[test]
fn reads_long_symbol_and_section_names() {
    let mut data = object();
    data[20..28].copy_from_slice(b"/4\0\0\0\0\0\0");
    data[74..82].copy_from_slice(&[0, 0, 0, 0, 4, 0, 0, 0]);
    let parsed = Object::parse(&data).unwrap();
    assert_eq!(parsed.sections[0].name, b"hello_world");
    assert_eq!(parsed.symbols[0].as_ref().unwrap().name, b"hello_world");
}

#[test]
fn rejects_bad_symbol_references_and_truncated_tables() {
    let mut data = object();
    data[68..72].copy_from_slice(&2u32.to_le_bytes());
    assert!(Object::parse(&data).is_err());
    let data = object();
    for length in 0..data.len() {
        assert!(
            Object::parse(&data[..length]).is_err(),
            "accepted {length} bytes"
        );
    }
}

/*
 * Mitts Link — CodeView type merge tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{merge, rewrite, space, Index, Space};
use crate::{
    coff::Object,
    pe::{codeview, pdb_types},
};
use std::{fs, process::Command};

#[test]
fn reports_wrong_type_stream_with_index_and_expected_space() {
    let map = [Index {
        space: Space::Item,
        value: 0x2000,
    }];
    let error = super::patch(&mut 0x1000u32.to_le_bytes(), 0, Space::Type, &map).unwrap_err();
    assert!(error.contains("0x1000") && error.contains("Type") && error.contains("Item"));
}

#[test]
fn codeview_label_type_is_preserved_and_requires_its_mode() {
    assert!(matches!(space(0x000e).unwrap(), Space::Type));
    let mut record = [1, 0];
    rewrite(0x000e, &mut record, &[]).unwrap();
    assert_eq!(record, [1, 0]);
    assert!(rewrite(0x000e, &mut [1], &[]).is_err());
}

#[test]
fn codeview_virtual_function_table_remaps_types_and_validates_names() {
    let map = [
        Index {
            space: Space::Type,
            value: 0x2000,
        },
        Index {
            space: Space::Type,
            value: 0x2001,
        },
    ];
    let mut body = [
        0, 0x10, 0, 0, 1, 0x10, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, b'A', 0,
    ];
    assert!(matches!(space(0x151d).unwrap(), Space::Type));
    rewrite(0x151d, &mut body, &map).unwrap();
    assert_eq!(u32::from_le_bytes(body[0..4].try_into().unwrap()), 0x2000);
    assert_eq!(u32::from_le_bytes(body[4..8].try_into().unwrap()), 0x2001);
    body[..8].fill(0);
    body[17] = b'X';
    assert!(rewrite(0x151d, &mut body, &map).is_err());
}

#[test]
fn codeview_method_list_remaps_types_and_preserves_virtual_offsets() {
    let map = [
        Index {
            space: Space::Type,
            value: 0x2000,
        },
        Index {
            space: Space::Type,
            value: 0x2001,
        },
    ];
    let mut body = [
        0, 0, 0, 0, 0, 0x10, 0, 0, 0x10, 0, 0, 0, 1, 0x10, 0, 0, 16, 0, 0, 0,
    ];
    assert!(matches!(space(0x1206).unwrap(), Space::Type));
    rewrite(0x1206, &mut body, &map).unwrap();
    assert_eq!(u32::from_le_bytes(body[4..8].try_into().unwrap()), 0x2000);
    assert_eq!(u32::from_le_bytes(body[12..16].try_into().unwrap()), 0x2001);
    assert_eq!(u32::from_le_bytes(body[16..20].try_into().unwrap()), 16);
    assert!(rewrite(0x1206, &mut body[..19], &map).is_err());
}

#[test]
fn codeview_cpp_virtual_overloads_merge() {
    let dir = std::env::temp_dir().join(format!("mitts-pdb-cpp-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("virtual.cc");
    let object = dir.join("virtual.obj");
    fs::write(&source, "struct A { virtual int f(int); virtual int f(double); virtual int g(); }; int A::f(int x) { return x; } int A::f(double) { return 1; } int A::g() { return 2; } extern \"C\" int mainCRTStartup() { A a; return a.g(); }").unwrap();
    let result = Command::new("clang++")
        .args([
            "--target=x86_64-pc-windows-msvc",
            "-g",
            "-gcodeview",
            "-O0",
            "-c",
        ])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&object).unwrap();
    let parsed = Object::parse(&bytes).unwrap();
    let section = parsed
        .sections
        .iter()
        .find(|section| section.name == b".debug$T")
        .unwrap();
    let records = codeview::types(section.data).unwrap();
    merge(&[records]).unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn remaps_type_and_item_indices_from_two_clang_objects() {
    let dir = std::env::temp_dir().join(format!("mitts-pdb-type-merge-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut inputs = Vec::new();
    for name in ["first", "second"] {
        let source = dir.join(format!("{name}.c"));
        let object = dir.join(format!("{name}.obj"));
        fs::write(&source, format!("int {name}(int x) {{ return x + 42; }}\n")).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        inputs.push(fs::read(object).unwrap());
    }
    let objects = inputs
        .iter()
        .map(|input| Object::parse(input).unwrap())
        .collect::<Vec<_>>();
    let records = objects
        .iter()
        .map(|object| {
            let section = object
                .sections
                .iter()
                .find(|section| section.name == b".debug$T")
                .unwrap();
            codeview::types(section.data).unwrap()
        })
        .collect::<Vec<_>>();
    let merged = merge(&records).unwrap();
    for (module, source) in records.iter().enumerate() {
        let arguments = source.iter().position(|record| record.0 == 0x1201).unwrap();
        let procedure = source.iter().position(|record| record.0 == 0x1008).unwrap();
        let function = source.iter().position(|record| record.0 == 0x1601).unwrap();
        let proc_index = merged.maps[module][procedure];
        let fn_index = merged.maps[module][function];
        assert_eq!(proc_index.space, Space::Type);
        assert_eq!(fn_index.space, Space::Item);
        let proc = &merged.types[(proc_index.value - 0x1000) as usize].1;
        let func = &merged.items[(fn_index.value - 0x1000) as usize].1;
        assert_eq!(
            u32::from_le_bytes(proc[8..12].try_into().unwrap()),
            merged.maps[module][arguments].value
        );
        assert_eq!(
            u32::from_le_bytes(func[4..8].try_into().unwrap()),
            proc_index.value
        );
    }
    assert_ne!(merged.maps[0][0].value, merged.maps[1][0].value);
    let records = merged
        .types
        .iter()
        .map(|(kind, body)| (*kind, body.as_slice()))
        .collect::<Vec<_>>();
    assert!(pdb_types::build(&records).is_ok());
    assert!(merge(&[vec![(0xffff, &[])]]).is_err());
    let mut invalid_procedure = [0u8; 12];
    invalid_procedure[8..12].copy_from_slice(&0x1005u32.to_le_bytes());
    assert!(merge(&[vec![(0x1008, &invalid_procedure)]]).is_err());
    let mut wrong_stream = [0u8; 8];
    wrong_stream[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    assert!(merge(&[vec![(0x1601, &wrong_stream)]]).is_err());
    fs::remove_dir_all(dir).unwrap();
}

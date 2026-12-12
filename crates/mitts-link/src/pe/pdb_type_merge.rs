/*
 * Mitts Link — CodeView type and item index remapping
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, u32_at, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Space {
    Type,
    Item,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Index {
    pub space: Space,
    pub value: u32,
}

pub(super) struct Merged {
    pub types: Vec<(u16, Vec<u8>)>,
    pub items: Vec<(u16, Vec<u8>)>,
    pub maps: Vec<Vec<Index>>,
}

fn space(kind: u16) -> Result<Space> {
    match kind {
        0x000a | 0x000e | 0x1001 | 0x1002 | 0x1008 | 0x1009 | 0x1201 | 0x1203 | 0x1205 | 0x1206
        | 0x1503 | 0x1504 | 0x1505 | 0x1506 | 0x1507 | 0x1519 | 0x151d => Ok(Space::Type),
        0x1601..=0x1607 => Ok(Space::Item),
        _ => Err(format!("unsupported CodeView type record {kind:#x}")),
    }
}

pub(super) fn patch(body: &mut [u8], at: usize, expected: Space, map: &[Index]) -> Result<()> {
    let old = u32_at(body, at)?;
    if old < 0x1000 {
        return Ok(());
    }
    let index = usize::try_from(old - 0x1000).map_err(|_| "CodeView type index overflows")?;
    let mapped = map
        .get(index)
        .ok_or("CodeView type index is out of range")?;
    if mapped.space != expected {
        return Err("CodeView type index references the wrong stream".into());
    }
    let destination = range(at, 4, body.len())?;
    body[destination].copy_from_slice(&mapped.value.to_le_bytes());
    Ok(())
}

fn array(
    body: &mut [u8],
    start: usize,
    count: usize,
    expected: Space,
    map: &[Index],
) -> Result<()> {
    let length = count
        .checked_mul(4)
        .ok_or("CodeView index array overflows")?;
    range(start, length, body.len())?;
    for index in 0..count {
        patch(body, start + index * 4, expected, map)?;
    }
    Ok(())
}

fn rewrite(kind: u16, body: &mut [u8], map: &[Index]) -> Result<()> {
    use Space::{Item, Type};
    match kind {
        0x000a => {
            let count = usize::from(u16_at(body, 0)?);
            crate::bytes::range(2, count.div_ceil(2), body.len())?;
        }
        0x000e => {
            u16_at(body, 0)?;
        }
        0x1001 | 0x1205 => patch(body, 0, Type, map)?,
        0x1002 => {
            patch(body, 0, Type, map)?;
            let mode = (u32_at(body, 4)? >> 5) & 7;
            if matches!(mode, 2 | 3) {
                patch(body, 8, Type, map)?;
            }
        }
        0x1008 => {
            patch(body, 0, Type, map)?;
            patch(body, 8, Type, map)?;
        }
        0x1009 => {
            for at in [0, 4, 8, 16] {
                patch(body, at, Type, map)?;
            }
        }
        0x1201 => {
            let count = u32_at(body, 0)? as usize;
            array(body, 4, count, Type, map)?;
        }
        0x1203 => super::pdb_fields::rewrite(body, map)?,
        0x1206 => {
            let mut at = 0;
            while at < body.len() {
                let attributes = u16_at(body, at)?;
                patch(body, at + 4, Type, map)?;
                let kind = (attributes >> 2) & 7;
                at += if matches!(kind, 4 | 6) { 12 } else { 8 };
                if at > body.len() {
                    return Err("truncated CodeView method list".into());
                }
            }
        }
        0x1503 => {
            patch(body, 0, Type, map)?;
            patch(body, 4, Type, map)?;
        }
        0x1504 | 0x1505 | 0x1519 => {
            for at in [4, 8, 12] {
                patch(body, at, Type, map)?;
            }
        }
        0x1506 => patch(body, 4, Type, map)?,
        0x1507 => {
            patch(body, 4, Type, map)?;
            patch(body, 8, Type, map)?;
        }
        0x151d => {
            patch(body, 0, Type, map)?;
            patch(body, 4, Type, map)?;
            let names = u32_at(body, 12)? as usize;
            let bytes = crate::bytes::range(16, names, body.len())?;
            if names == 0 || body[bytes.end - 1] != 0 {
                return Err("invalid CodeView virtual table names".into());
            }
        }
        0x1601 => {
            patch(body, 0, Item, map)?;
            patch(body, 4, Type, map)?;
        }
        0x1602 => {
            patch(body, 0, Type, map)?;
            patch(body, 4, Type, map)?;
        }
        0x1603 => {
            let count = usize::from(u16_at(body, 0)?);
            array(body, 2, count, Item, map)?;
        }
        0x1604 => {
            let count = u32_at(body, 0)? as usize;
            array(body, 4, count, Item, map)?;
        }
        0x1605 => patch(body, 0, Item, map)?,
        0x1606 => {
            patch(body, 0, Type, map)?;
            patch(body, 4, Item, map)?;
        }
        0x1607 => patch(body, 0, Type, map)?,
        _ => return Err(format!("unsupported CodeView type record {kind:#x}")),
    }
    Ok(())
}

pub(super) fn merge(modules: &[Vec<(u16, &[u8])>]) -> Result<Merged> {
    let mut type_count = 0u32;
    let mut item_count = 0u32;
    let mut maps = Vec::with_capacity(modules.len());
    for records in modules {
        let mut map = Vec::with_capacity(records.len());
        for &(kind, body) in records {
            if kind == 0x1515 {
                return Err(super::pdb_type_server::unsupported(body)?);
            }
            let space = space(kind)?;
            let counter = if space == Space::Type {
                &mut type_count
            } else {
                &mut item_count
            };
            let value = 0x1000u32
                .checked_add(*counter)
                .ok_or("PDB type index overflows")?;
            *counter = counter.checked_add(1).ok_or("PDB type index overflows")?;
            map.push(Index { space, value });
        }
        maps.push(map);
    }
    let mut types = Vec::new();
    let mut items = Vec::new();
    for (records, map) in modules.iter().zip(&maps) {
        for &(kind, body) in records {
            let mut body = body.to_vec();
            rewrite(kind, &mut body, map)?;
            let target = if space(kind)? == Space::Type {
                &mut types
            } else {
                &mut items
            };
            target.push((kind, body));
        }
    }
    Ok(Merged { types, items, maps })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{merge, rewrite, space, Index, Space};
    use crate::{
        coff::Object,
        pe::{codeview, pdb_types},
    };
    use std::{fs, process::Command};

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
}

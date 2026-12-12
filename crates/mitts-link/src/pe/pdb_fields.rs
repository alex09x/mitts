/*
 * Mitts Link — CodeView field-list records
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::pdb_type_merge::{patch, Index, Space};
use crate::bytes::{range, u16_at, Result};

fn numeric(bytes: &[u8], at: usize) -> Result<usize> {
    let kind = u16_at(bytes, at)?;
    let length = match kind {
        0..=0x7fff => 2,
        0x8000 => 3,
        0x8001 | 0x8002 => 4,
        0x8003 | 0x8004 => 6,
        0x8009 | 0x800a => 10,
        _ => return Err(format!("unsupported CodeView numeric leaf {kind:#x}")),
    };
    range(at, length, bytes.len())?;
    at.checked_add(length)
        .ok_or_else(|| "CodeView numeric offset overflows".into())
}

fn string_end(bytes: &[u8], at: usize) -> Result<usize> {
    let rest = bytes
        .get(at..)
        .ok_or("CodeView field name offset is out of range")?;
    let length = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated CodeView field name")?;
    at.checked_add(length + 1)
        .ok_or_else(|| "CodeView field name offset overflows".into())
}

pub(super) fn rewrite(bytes: &mut [u8], map: &[Index]) -> Result<()> {
    let mut at = 0usize;
    while at < bytes.len() {
        let leaf = u16_at(bytes, at)?;
        at = at.checked_add(2).ok_or("CodeView field offset overflows")?;
        match leaf {
            0x150d => {
                // LF_MEMBER: attributes, type, numeric offset, name
                range(at, 6, bytes.len())?;
                patch(bytes, at + 2, Space::Type, map)?;
                at = string_end(bytes, numeric(bytes, at + 6)?)?;
            }
            0x1502 => {
                // LF_ENUMERATE: attributes, numeric value, name
                range(at, 2, bytes.len())?;
                at = string_end(bytes, numeric(bytes, at + 2)?)?;
            }
            0x1400 => {
                // LF_BCLASS: attributes, type, numeric offset
                range(at, 6, bytes.len())?;
                patch(bytes, at + 2, Space::Type, map)?;
                at = numeric(bytes, at + 6)?;
            }
            0x150e | 0x1510 => {
                // LF_STMEMBER or LF_NESTTYPE
                range(at, 6, bytes.len())?;
                patch(bytes, at + 2, Space::Type, map)?;
                at = string_end(bytes, at + 6)?;
            }
            0x1404 | 0x1409 => {
                // LF_INDEX or LF_VFUNCTAB: padding and type
                range(at, 6, bytes.len())?;
                patch(bytes, at + 2, Space::Type, map)?;
                at += 6;
            }
            0x150f => {
                // LF_METHOD: overload count, method-list type and name
                range(at, 6, bytes.len())?;
                patch(bytes, at + 2, Space::Type, map)?;
                at = string_end(bytes, at + 6)?;
            }
            0x1511 => {
                // LF_ONEMETHOD: attributes, type, optional virtual offset and name
                let attributes = u16_at(bytes, at)?;
                patch(bytes, at + 2, Space::Type, map)?;
                let kind = (attributes >> 2) & 7;
                let offset = if matches!(kind, 4 | 6) { 10 } else { 6 };
                at = string_end(bytes, at + offset)?;
            }
            _ => return Err(format!("unsupported CodeView field record {leaf:#x}")),
        }
        let padding = (4 - at % 4) % 4;
        if padding != 0 {
            let part = range(at, padding, bytes.len())?;
            for (index, &byte) in bytes[part].iter().enumerate() {
                if byte != 0xf0 + (padding - index) as u8 {
                    return Err("invalid CodeView field padding".into());
                }
            }
            at += padding;
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{
        coff::Object,
        pe::{codeview, pdb_type_merge},
    };
    use std::{fs, process::Command};

    #[test]
    fn rewrites_struct_members_emitted_by_clang() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-fields-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("types.c");
        let object = dir.join("types.obj");
        fs::write(&source, "struct A { int n; }; struct B { struct A a; int x; }; int sample(struct B *b) { return b->a.n; }\n").unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let raw = fs::read(object).unwrap();
        let obj = Object::parse(&raw).unwrap();
        let section = obj.sections.iter().find(|s| s.name == b".debug$T").unwrap();
        let records = codeview::types(section.data).unwrap();
        let map = (0..records.len())
            .map(|i| Index {
                space: Space::Type,
                value: 0x2000 + i as u32,
            })
            .collect::<Vec<_>>();
        let mut changed = false;
        for (_, field) in records.iter().filter(|(kind, _)| *kind == 0x1203) {
            let mut output = field.to_vec();
            rewrite(&mut output, &map).unwrap();
            changed |= output != *field;
        }
        assert!(
            changed,
            "the fixture must contain a field referring to a user-defined type"
        );
        let merged = pdb_type_merge::merge(&[records.clone(), records.clone()]).unwrap();
        let (index, (_, original)) = records
            .iter()
            .enumerate()
            .find(|(_, (kind, _))| *kind == 0x1606)
            .unwrap();
        let item = &merged.items[(merged.maps[1][index].value - 0x1000) as usize].1;
        for offset in [0, 4] {
            let old = u32::from_le_bytes(original[offset..offset + 4].try_into().unwrap());
            let new = u32::from_le_bytes(item[offset..offset + 4].try_into().unwrap());
            assert_eq!(new, merged.maps[1][(old - 0x1000) as usize].value);
        }
        assert!(rewrite(&mut [0xff, 0xff], &[]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

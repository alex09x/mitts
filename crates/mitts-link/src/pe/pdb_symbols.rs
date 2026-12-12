/*
 * Mitts Link — CodeView symbol type-index rewriting
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::pdb_type_merge::{patch, Index, Space};

pub(super) fn diagnose(
    bytes: &[u8],
    map: &[Index],
    records: &[(u16, &[u8])],
) -> Result<Option<String>> {
    let mut at = 0usize;
    while at < bytes.len() {
        let size = usize::from(u16_at(bytes, at)?);
        if size < 2 {
            return Err("invalid CodeView symbol record length".into());
        }
        let whole = range(at, size + 2, bytes.len())?;
        let kind = u16_at(bytes, at + 2)?;
        if kind != 0x1176 {
            let mut record = bytes[whole.clone()].to_vec();
            if let Err(error) = rewrite(&mut record, map, records) {
                if kind == 0x1107 && map.first().is_some_and(|i| i.space == Space::Server) {
                    let old = u32_at(&record, 4)?;
                    let position = old.checked_sub(0x1000).map(|i| i as usize + 1);
                    let leaf = position.and_then(|i| records.get(i)).map(|r| r.0);
                    return Ok(Some(format!("{error} (symbol record {kind:#x}, server types {}, indexed leaf {leaf:?})", map[0].value)));
                }
                return Ok(Some(format!("{error} (symbol record {kind:#x})")));
            }
        }
        at = whole.end;
    }
    Ok(None)
}
use crate::bytes::{range, u16_at, u32_at, Result};

pub(super) fn rewrite(bytes: &mut [u8], map: &[Index], records: &[(u16, &[u8])]) -> Result<()> {
    let mut at = 0usize;
    while at < bytes.len() {
        let length = usize::from(u16_at(bytes, at)?);
        if length < 2 {
            return Err("invalid CodeView symbol record length".into());
        }
        let start = at
            .checked_add(2)
            .ok_or("CodeView symbol offset overflows")?;
        let record_range = range(start, length, bytes.len())?;
        let record = &mut bytes[record_range];
        let kind = u16_at(record, 0)?;
        let body = &mut record[2..];
        match kind {
            0x110f | 0x1110 => patch(body, 24, Space::Type, map)?,
            0x1146 | 0x1147 => {
                let id = u32_at(body, 24)?;
                if id == 0 {
                    // T_NOTYPE carries no function signature; keep the sentinel in the PDB.
                    let replacement = if kind == 0x1146 { 0x110fu16 } else { 0x1110u16 };
                    record[..2].copy_from_slice(&replacement.to_le_bytes());
                    at = start
                        .checked_add(length)
                        .ok_or("CodeView symbol offset overflows")?;
                    continue;
                }
                let local = id
                    .checked_sub(0x1000)
                    .ok_or_else(|| format!("invalid CodeView function item index {id:#x}"))?
                    as usize;
                let record_index = if let Some(marker) =
                    map.first().filter(|entry| entry.space == Space::Server)
                {
                    local
                        .checked_add(1 + marker.value as usize)
                        .ok_or("CodeView function item index overflows")?
                } else {
                    local
                };
                let (leaf, definition) = records
                    .get(record_index)
                    .ok_or("CodeView function item is out of range")?;
                if !matches!(leaf, 0x1601 | 0x1602) {
                    static NOTED: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !NOTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        eprintln!(
                            "note: PDB contains a procedure without a translatable function type"
                        );
                    }
                    body[24..28].copy_from_slice(&7u32.to_le_bytes()); // T_NOTTRANS
                    let replacement = if kind == 0x1146 { 0x110fu16 } else { 0x1110u16 };
                    record[..2].copy_from_slice(&replacement.to_le_bytes());
                    at = start
                        .checked_add(length)
                        .ok_or("CodeView symbol offset overflows")?;
                    continue;
                }
                let function_type = u32_at(definition, 4)?;
                let destination = range(24, 4, body.len())?;
                body[destination].copy_from_slice(&function_type.to_le_bytes());
                patch(body, 24, Space::Type, map)?;
                let replacement = if kind == 0x1146 { 0x110fu16 } else { 0x1110u16 };
                record[..2].copy_from_slice(&replacement.to_le_bytes());
            }
            0x1106 | 0x1107 | 0x1108 | 0x110c | 0x110d | 0x1112 | 0x1113 | 0x113e => {
                patch(body, 0, Space::Type, map)?
            }
            0x110b | 0x1111 => patch(body, 4, Space::Type, map)?,
            0x114c => patch(body, 0, Space::Item, map)?,
            0x114d => patch(body, 8, Space::Item, map)?,
            0x1139 => patch(body, 8, Space::Type, map)?,
            0x115e => patch(body, 8, Space::Type, map)?,
            0x1153 => {
                patch(body, 0, Space::Type, map)?;
                range(0, 11, body.len())?;
                if !body[10..].contains(&0) {
                    return Err("unterminated CodeView static variable name".into());
                }
            }
            0x113a => {
                range(0, 8, body.len())?;
            }
            0x113d => {
                let mut pos = 1;
                loop {
                    let tail = body
                        .get(pos..)
                        .ok_or("truncated CodeView environment block")?;
                    let key = tail
                        .iter()
                        .position(|&byte| byte == 0)
                        .ok_or("unterminated CodeView environment key")?;
                    if key == 0 {
                        break;
                    }
                    pos += key + 1;
                    let tail = body
                        .get(pos..)
                        .ok_or("truncated CodeView environment block")?;
                    let value = tail
                        .iter()
                        .position(|&byte| byte == 0)
                        .ok_or("unterminated CodeView environment value")?;
                    pos += value + 1;
                }
            }
            0x1124 => {
                if !body.contains(&0) {
                    return Err("unterminated CodeView namespace".into());
                }
            }
            0x1105 => {
                range(0, 7, body.len())?;
                if !body[7..].contains(&0) {
                    return Err("unterminated CodeView label name".into());
                }
            }
            0x1159 => {
                range(0, 24, body.len())?;
            }
            0x115a | 0x115b | 0x1168 => {
                let count = usize::try_from(u32_at(body, 0)?)
                    .map_err(|_| "CodeView call graph is too large")?;
                let length = count
                    .checked_mul(4)
                    .ok_or("CodeView call graph is too large")?;
                range(4, length, body.len())?;
                for index in 0..count {
                    patch(body, 4 + index * 4, Space::Item, map)?;
                }
            }
            0x114f => record[..2].copy_from_slice(&0x0006u16.to_le_bytes()),
            0x0006 | 0x1012 | 0x1101 | 0x1116 | 0x113c | 0x1141..=0x1145 | 0x114e => {}
            _ => return Err(format!("unsupported CodeView symbol record {kind:#x}")),
        }
        at = start
            .checked_add(length)
            .ok_or("CodeView symbol offset overflows")?;
    }
    Ok(())
}

pub(super) fn rewrite_inlinees(bytes: &mut [u8], map: &[Index]) -> Result<()> {
    let signature = u32_at(bytes, 0)?;
    if signature > 1 {
        return Err("unsupported CodeView inlinee-lines signature".into());
    }
    let mut at = 4usize;
    while at < bytes.len() {
        range(at, 12, bytes.len())?;
        patch(bytes, at, Space::Item, map)?;
        at = at
            .checked_add(12)
            .ok_or("CodeView inlinee offset overflows")?;
        if signature == 1 {
            let count = u32_at(bytes, at)? as usize;
            at = at
                .checked_add(4)
                .ok_or("CodeView inlinee offset overflows")?;
            let length = count
                .checked_mul(4)
                .ok_or("CodeView inlinee file list overflows")?;
            range(at, length, bytes.len())?;
            at = at
                .checked_add(length)
                .ok_or("CodeView inlinee offset overflows")?;
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{rewrite, rewrite_inlinees};
    use crate::{
        coff::Object,
        pe::{
            codeview,
            pdb_type_merge::{merge, Space},
        },
    };
    use std::{fs, process::Command};

    #[test]
    fn preserves_environment_block_and_rejects_missing_terminator() {
        let mut record = vec![8, 0, 0x3d, 0x11, 0, b'k', 0, b'v', 0, 0];
        let original = record.clone();
        rewrite(&mut record, &[], &[]).unwrap();
        assert_eq!(record, original);
        record.pop();
        record[0] = 7;
        assert!(rewrite(&mut record, &[], &[]).is_err());
    }

    #[test]
    fn preserves_namespace_and_rejects_missing_terminator() {
        let mut record = vec![5, 0, 0x24, 0x11, b'n', b's', 0];
        let original = record.clone();
        rewrite(&mut record, &[], &[]).unwrap();
        assert_eq!(record, original);
        record[6] = b'x';
        assert!(rewrite(&mut record, &[], &[]).is_err());
    }

    #[test]
    fn procedure_without_type_preserves_no_type_sentinel() {
        let mut record = vec![0; 32];
        record[..2].copy_from_slice(&30u16.to_le_bytes());
        record[2..4].copy_from_slice(&0x1147u16.to_le_bytes());
        rewrite(&mut record, &[], &[]).unwrap();
        assert_eq!(u16::from_le_bytes(record[2..4].try_into().unwrap()), 0x1110);
        assert_eq!(u32::from_le_bytes(record[28..32].try_into().unwrap()), 0);
    }

    #[test]
    fn procedure_with_non_function_item_is_marked_untranslated() {
        let mut record = vec![0; 32];
        record[..2].copy_from_slice(&30u16.to_le_bytes());
        record[2..4].copy_from_slice(&0x1147u16.to_le_bytes());
        record[28..32].copy_from_slice(&0x1000u32.to_le_bytes());
        rewrite(&mut record, &[], &[(0x1605, &[])]).unwrap();
        assert_eq!(u16::from_le_bytes(record[2..4].try_into().unwrap()), 0x1110);
        assert_eq!(u32::from_le_bytes(record[28..32].try_into().unwrap()), 7);
    }

    #[test]
    fn call_and_heap_sites_remap_types_and_reject_truncation() {
        let map = [super::Index {
            space: Space::Type,
            value: 0x2000,
        }];
        for kind in [0x39, 0x5e] {
            let mut record = vec![14, 0, kind, 0x11, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0x10, 0, 0];
            rewrite(&mut record, &map, &[]).unwrap();
            assert_eq!(
                u32::from_le_bytes(record[12..16].try_into().unwrap()),
                0x2000
            );
            record.pop();
            record[0] = 13;
            assert!(rewrite(&mut record, &map, &[]).is_err());
        }
    }

    #[test]
    fn frame_cookie_is_preserved_and_requires_all_fields() {
        let mut record = vec![10, 0, 0x3a, 0x11, 1, 2, 3, 4, 5, 6, 7, 8];
        let original = record.clone();
        rewrite(&mut record, &[], &[]).unwrap();
        assert_eq!(record, original);
        record.pop();
        record[0] = 9;
        assert!(rewrite(&mut record, &[], &[]).is_err());
    }

    #[test]
    fn diagnoses_symbol_kind_on_type_stream_mismatch() {
        let map = [super::Index {
            space: Space::Item,
            value: 0x2000,
        }];
        let bytes = [10, 0, 0x11, 0x11, 0, 0, 0, 0, 0, 0x10, 0, 0];
        let error = super::diagnose(&bytes, &map, &[]).unwrap().unwrap();
        assert!(
            error.contains("0x1111") && error.contains("0x1000"),
            "{error}"
        );
    }

    #[test]
    fn rewrites_call_graph_item_indices_and_rejects_truncation() {
        use super::Index;
        let map = [
            Index {
                space: Space::Item,
                value: 0x2001,
            },
            Index {
                space: Space::Item,
                value: 0x2002,
            },
        ];
        for kind in [0x115au16, 0x115b, 0x1168] {
            let mut record = Vec::new();
            record.extend(14u16.to_le_bytes());
            record.extend(kind.to_le_bytes());
            record.extend(2u32.to_le_bytes());
            record.extend(0x1000u32.to_le_bytes());
            record.extend(0x1001u32.to_le_bytes());
            rewrite(&mut record, &map, &[]).unwrap();
            assert_eq!(
                u32::from_le_bytes(record[8..12].try_into().unwrap()),
                0x2001
            );
            assert_eq!(
                u32::from_le_bytes(record[12..16].try_into().unwrap()),
                0x2002
            );
            record[4..8].copy_from_slice(&3u32.to_le_bytes());
            assert!(rewrite(&mut record, &map, &[]).is_err());
        }
    }

    #[test]
    fn rewrites_clang_procedures_and_build_info_for_two_objects() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-symbols-{}", std::process::id()));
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
                codeview::types(
                    object
                        .sections
                        .iter()
                        .find(|section| section.name == b".debug$T")
                        .unwrap()
                        .data,
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        let merged = merge(&records).unwrap();
        for (module, object) in objects.iter().enumerate() {
            let mut found_proc = false;
            let mut found_build = false;
            for section in object
                .sections
                .iter()
                .filter(|section| section.name == b".debug$S")
            {
                for (kind, data) in codeview::symbols(section.data).unwrap() {
                    if kind != 0xf1 {
                        continue;
                    }
                    let mut bytes = data.to_vec();
                    rewrite(&mut bytes, &merged.maps[module], &records[module]).unwrap();
                    let mut at = 0;
                    while at < bytes.len() {
                        let length =
                            u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
                        let kind = u16::from_le_bytes(bytes[at + 2..at + 4].try_into().unwrap());
                        if kind == 0x1110 {
                            let value =
                                u32::from_le_bytes(bytes[at + 28..at + 32].try_into().unwrap());
                            assert!(merged.maps[module]
                                .iter()
                                .any(|index| index.space == Space::Type && index.value == value));
                            found_proc = true;
                        } else if kind == 0x114c {
                            let value =
                                u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap());
                            assert!(merged.maps[module]
                                .iter()
                                .any(|index| index.space == Space::Item && index.value == value));
                            found_build = true;
                        }
                        at += 2 + length;
                    }
                }
            }
            assert!(found_proc && found_build);
        }
        let mut invalid = [2, 0, 0xff, 0xff];
        assert!(rewrite(&mut invalid, &[], &[]).is_err());
        assert!(rewrite_inlinees(&mut [2, 0, 0, 0], &[]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

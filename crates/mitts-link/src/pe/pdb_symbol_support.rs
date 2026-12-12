/*
 * Mitts Link — CodeView symbol support checks
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, Result};
use std::collections::BTreeSet;

pub(super) fn diagnose(
    bytes: &[u8],
    map: &[super::pdb_type_merge::Index],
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
            if let Err(error) = super::pdb_symbols::rewrite(&mut record, map, records) {
                return Ok(Some(format!("{error} (symbol record {kind:#x})")));
            }
        }
        at = whole.end;
    }
    Ok(None)
}

pub(super) fn patch_symbol(
    body: &mut [u8],
    at: usize,
    expected: super::pdb_type_merge::Space,
    map: &[super::pdb_type_merge::Index],
) -> Result<()> {
    use super::pdb_type_merge::{patch, Space};
    let index = crate::bytes::u32_at(body, at)?;
    if let Some(server) = map.first().filter(|entry| entry.space == Space::Server) {
        let types = usize::try_from(server.value).map_err(|_| "invalid type-server size")?;
        let items = map
            .len()
            .checked_sub(1)
            .and_then(|n| n.checked_sub(types))
            .ok_or("invalid type-server size")?;
        let count = match expected {
            Space::Type => types,
            Space::Item => items,
            Space::Server => return Err("invalid type-server index kind".into()),
        };
        if index >= 0x1000 && (index - 0x1000) as usize >= count {
            static NOTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !NOTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("note: PDB contains a symbol without a translatable type or item");
            }
            let destination = range(at, 4, body.len())?;
            body[destination].copy_from_slice(&7u32.to_le_bytes()); // T_NOTTRANS
            return Ok(());
        }
    }
    patch(body, at, expected, map)
}

pub(super) fn collect(data: &[u8], unknown: &mut BTreeSet<u16>) -> Result<()> {
    let mut at = 0;
    while at < data.len() {
        let size = usize::from(u16_at(data, at)?);
        if size < 2 {
            return Err("invalid CodeView symbol record length".into());
        }
        let start = at
            .checked_add(2)
            .ok_or("CodeView symbol offset overflows")?;
        let record = range(start, size, data.len())?;
        let kind = u16_at(data, start)?;
        if !matches!(kind,
            0x0006 | 0x1012 | 0x1101 | 0x1105..=0x1108 | 0x110b..=0x110d | 0x110f | 0x1110 |
            0x1111 | 0x1112 | 0x1113 | 0x1116 | 0x1124 | 0x1139 | 0x113a | 0x113c..=0x113e |
            0x1141..=0x1147 | 0x114c..=0x114f | 0x1153 | 0x1159..=0x115b | 0x115e | 0x1168 | 0x1176
        ) {
            unknown.insert(kind);
        }
        at = record.end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn external_constant_outside_type_stream_is_not_translated() {
        use super::super::pdb_type_merge::{Index, Space};
        let map = [
            Index {
                space: Space::Server,
                value: 1,
            },
            Index {
                space: Space::Type,
                value: 0x2000,
            },
            Index {
                space: Space::Item,
                value: 0x3000,
            },
        ];
        let mut record = [6, 0, 7, 0x11, 1, 0x10, 0, 0];
        super::super::pdb_symbols::rewrite(&mut record, &map, &[]).unwrap();
        assert_eq!(u32::from_le_bytes(record[4..8].try_into().unwrap()), 7);
        let mut valid = [6, 0, 7, 0x11, 0, 0x10, 0, 0];
        super::super::pdb_symbols::rewrite(&mut valid, &map, &[]).unwrap();
        assert_eq!(u32::from_le_bytes(valid[4..8].try_into().unwrap()), 0x2000);
        let mut variable = [6, 0, 0x0c, 0x11, 1, 0x10, 0, 0];
        super::super::pdb_symbols::rewrite(&mut variable, &map, &[]).unwrap();
        assert_eq!(u32::from_le_bytes(variable[4..8].try_into().unwrap()), 7);
        let mut item = 0x1000u32.to_le_bytes();
        super::patch_symbol(&mut item, 0, Space::Item, &map).unwrap();
        assert_eq!(u32::from_le_bytes(item), 0x3000);
        let mut missing_item = 0x1001u32.to_le_bytes();
        super::patch_symbol(&mut missing_item, 0, Space::Item, &map).unwrap();
        assert_eq!(u32::from_le_bytes(missing_item), 7);
        let mut proc = vec![0u8; 39];
        proc[0..2].copy_from_slice(&37u16.to_le_bytes());
        proc[2..4].copy_from_slice(&0x1147u16.to_le_bytes());
        proc[28..32].copy_from_slice(&0x1001u32.to_le_bytes());
        super::super::pdb_symbols::rewrite(&mut proc, &map, &[]).unwrap();
        assert_eq!(u16::from_le_bytes(proc[2..4].try_into().unwrap()), 0x1110);
        assert_eq!(u32::from_le_bytes(proc[28..32].try_into().unwrap()), 7);
    }

    #[test]
    fn diagnoses_symbol_kind_on_type_stream_mismatch() {
        use super::super::pdb_type_merge::{Index, Space};
        let map = [Index {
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
    fn reports_all_unknown_symbols_and_rejects_truncation() {
        let mut unknown = std::collections::BTreeSet::new();
        let bytes = [
            2, 0, 0x34, 0x12, 2, 0, 0x39, 0x11, 2, 0, 0x11, 0x11, 2, 0, 0x35, 0x12,
        ];
        super::collect(&bytes, &mut unknown).unwrap();
        assert_eq!(unknown.into_iter().collect::<Vec<_>>(), [0x1234, 0x1235]);
        assert!(super::collect(&bytes[..15], &mut Default::default()).is_err());
    }

    #[test]
    fn writer_reports_unknown_kinds_from_all_modules() {
        let section = |kind: u16| {
            let mut data = 4u32.to_le_bytes().to_vec();
            data.extend_from_slice(&0xf1u32.to_le_bytes());
            data.extend_from_slice(&4u32.to_le_bytes());
            data.extend_from_slice(&2u16.to_le_bytes());
            data.extend_from_slice(&kind.to_le_bytes());
            data
        };
        let first = section(0x1234);
        let second = section(0x1235);
        let input = |name, symbols| super::super::pdb_writer::Input {
            name,
            object: name,
            symbols,
            types: None,
        };
        let result = super::super::pdb_writer::build(
            &[input("one", vec![&first]), input("two", vec![&second])],
            [0; 16],
        );
        let error = result.unwrap_err();
        assert!(
            error.contains("0x1234") && error.contains("0x1235"),
            "{error}"
        );
    }
}

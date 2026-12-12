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

/*
 * Mitts Link — Borrowed ELF relocation tables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::{Relocation, Section, REL, RELA};
use crate::bytes::Result;

#[derive(Default)]
pub struct RelocationTables<'a> {
    tables: Vec<RelocationTable<'a>>,
    len: usize,
}

pub struct RelocationTable<'a> {
    pub section: usize,
    first: usize,
    entries: &'a [[u8; 24]],
}

impl<'a> RelocationTables<'a> {
    pub(super) fn read(
        sections: &mut [Section<'a>],
        symbol_table: Option<usize>,
        symbols: usize,
        keep_rustc: bool,
    ) -> Result<Self> {
        let mut result = Self::default();
        for index in 0..sections.len() {
            let section = &sections[index];
            if !matches!(section.kind, RELA | REL) {
                continue;
            }
            let target = sections
                .get(section.info)
                .ok_or("invalid relocation section target")?;
            if !target.allocated() {
                if keep_rustc && target.rust_metadata() {
                    sections[section.info].metadata_relocations = true;
                }
                continue;
            }
            let (entries, extra) = section.data.as_chunks::<24>();
            if section.kind != RELA
                || Some(section.link) != symbol_table
                || section.entsize != 24
                || !extra.is_empty()
            {
                return Err("expected RELA relocations using the object symbol table".into());
            }
            if entries.iter().any(|entry| symbol(entry) >= symbols) {
                return Err("relocation symbol index out of range".into());
            }
            if !entries.is_empty() {
                result.tables.push(RelocationTable {
                    section: section.info,
                    first: result.len,
                    entries,
                });
                result.len = result
                    .len
                    .checked_add(entries.len())
                    .ok_or("ELF relocation count overflows")?;
            }
        }
        Ok(result)
    }

    pub fn tables(&self) -> &[RelocationTable<'a>] {
        &self.tables
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn get(&self, index: usize) -> Option<Relocation> {
        let table = self.tables.get(self.table_at(index))?;
        let entry = table.entries.get(index - table.first)?;
        Some(decode(table.section, entry))
    }

    pub fn range(&self, range: Range<usize>) -> impl Iterator<Item = RelocationTable<'a>> + '_ {
        self.tables[self.table_at(range.start)..]
            .iter()
            .take_while(move |table| table.first < range.end)
            .filter_map(move |table| {
                let start = range.start.saturating_sub(table.first);
                let end = (range.end - table.first).min(table.entries.len());
                (start < end).then(|| RelocationTable {
                    section: table.section,
                    first: table.first + start,
                    entries: &table.entries[start..end],
                })
            })
    }

    fn table_at(&self, index: usize) -> usize {
        self.tables
            .partition_point(|table| table.first + table.entries.len() <= index)
    }
}

impl<'a> RelocationTable<'a> {
    pub fn encoded_bytes(&self) -> &'a [u8] {
        self.entries.as_flattened()
    }

    pub fn first(&self) -> usize {
        self.first
    }

    pub fn iter(&self) -> impl Iterator<Item = Relocation> + Clone + 'a {
        let section = self.section;
        self.entries.iter().map(move |entry| decode(section, entry))
    }
}

fn symbol(entry: &[u8; 24]) -> usize {
    u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize
}

fn decode(section: usize, entry: &[u8; 24]) -> Relocation {
    Relocation {
        section,
        offset: u64::from_le_bytes(entry[0..8].try_into().unwrap()),
        kind: u32::from_le_bytes(entry[8..12].try_into().unwrap()),
        symbol: symbol(entry),
        addend: i64::from_le_bytes(entry[16..24].try_into().unwrap()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{ALLOC, PROGBITS};

    #[test]
    fn lookup_and_batches_follow_encoded_order_between_tables() {
        let first = [entry(1, 2, 6, -11), entry(2, 3, 7, -12)];
        let middle = [entry(3, 4, 8, -13)];
        let last = [entry(4, u32::MAX, 9, -14), entry(5, 5, 10, -15)];
        let mut inputs = [
            section(PROGBITS, ALLOC, 0, 0, &[]),
            section(PROGBITS, ALLOC, 0, 0, &[]),
            section(PROGBITS, ALLOC, 0, 0, &[]),
            section(RELA, 0, 9, 0, first.as_flattened()),
            section(RELA, 0, 9, 1, middle.as_flattened()),
            section(RELA, 0, 9, 0, last.as_flattened()),
        ];
        let relocations = RelocationTables::read(&mut inputs, Some(9), 11, false).unwrap();
        assert_eq!(relocations.len(), 5);
        let picked: Vec<_> = relocations
            .range(1..4)
            .flat_map(|table| table.iter())
            .map(|r| (r.section, r.offset, r.kind, r.symbol, r.addend))
            .collect();
        assert_eq!(
            picked,
            [
                (0, 2, 3, 7, -12),
                (1, 3, 4, 8, -13),
                (0, 4, u32::MAX, 9, -14)
            ]
        );
        assert_eq!(relocations.get(2).unwrap().symbol, 8);
        assert!(relocations.get(5).is_none());
        assert!(relocations.range(2..2).next().is_none());
        assert_eq!(
            relocations
                .range(1..4)
                .map(|table| table.first())
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }

    #[test]
    fn unused_relocations_still_validate_symbol_indices_on_read() {
        let invalid = entry(0, 0, 2, 0);
        let mut sections = [
            section(PROGBITS, ALLOC, 0, 0, &[]),
            section(RELA, 0, 2, 0, &invalid),
        ];
        assert_eq!(
            RelocationTables::read(&mut sections, Some(2), 2, false)
                .err()
                .as_deref(),
            Some("relocation symbol index out of range")
        );
    }

    fn entry(offset: u64, kind: u32, symbol: u32, addend: i64) -> [u8; 24] {
        let mut raw = [0; 24];
        raw[0..8].copy_from_slice(&offset.to_le_bytes());
        raw[8..12].copy_from_slice(&kind.to_le_bytes());
        raw[12..16].copy_from_slice(&symbol.to_le_bytes());
        raw[16..24].copy_from_slice(&addend.to_le_bytes());
        raw
    }

    fn section(kind: u32, flags: u64, link: usize, info: usize, data: &[u8]) -> Section<'_> {
        Section {
            name: &[],
            kind,
            discarded: false,
            metadata_relocations: false,
            flags,
            align: 1,
            size: data.len() as u64,
            data,
            link,
            info,
            entsize: 24,
        }
    }
}

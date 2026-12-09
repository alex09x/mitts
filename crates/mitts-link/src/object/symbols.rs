/*
 * Mitts Link — ELF object symbols and bounded name-table reads
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{string, u16_at, u32_at, u64_at, Result};

use super::{Section, Symbol, ABS, STRTAB, UNDEF};

pub(super) struct Names(pub(super) Option<usize>);

impl Names {
    pub(super) fn get<'a>(&mut self, table: &'a [u8], offset: u32) -> Result<&'a [u8]> {
        let Some(remaining) = &mut self.0 else {
            return string(table, offset);
        };
        let rest = table
            .get(offset as usize..)
            .ok_or("string table offset out of range")?;
        let name = string(&rest[..rest.len().min(*remaining)], 0)?;
        *remaining -= name.len() + 1;
        Ok(name)
    }
}

pub(super) fn read_symbols<'a>(
    table: &Section<'a>,
    sections: &[Section<'a>],
    strings: &mut Names,
) -> Result<Vec<Symbol<'a>>> {
    let (entries, extra) = table.data.as_chunks::<24>();
    if table.entsize != 24 || !extra.is_empty() {
        return Err("unsupported symbol table".into());
    }
    let names = sections
        .get(table.link)
        .filter(|s| s.kind == STRTAB)
        .ok_or("missing symbol name string table")?
        .data;
    if strings.0.is_some_and(|remaining| entries.len() > remaining) {
        return Err("symbol count exceeds the proof name budget".into());
    }
    let mut symbols = Vec::new();
    symbols
        .try_reserve_exact(entries.len().min(4096))
        .map_err(|error| error.to_string())?;
    for entry in entries {
        let info = entry[4];
        let s = Symbol {
            name: strings.get(names, u32_at(entry, 0)?)?,
            section: u16_at(entry, 6)?,
            value: u64_at(entry, 8)?,
            size: u64_at(entry, 16)?,
            binding: info >> 4,
            visibility: entry[5] & 3,
            kind: info & 15,
        };
        if s.section != UNDEF
            && s.section != ABS
            && (s.section >= 0xff00 || usize::from(s.section) >= sections.len())
        {
            return Err(format!(
                "unsupported section for symbol {}",
                String::from_utf8_lossy(s.name)
            ));
        }
        if s.binding > 2 || s.kind == 10 {
            return Err(format!(
                "unsupported ELF symbol {}",
                String::from_utf8_lossy(s.name)
            ));
        }
        if s.kind == crate::tls::SYMBOL
            && s.section != UNDEF
            && (s.section == ABS || !sections[usize::from(s.section)].thread_local())
        {
            return Err(format!(
                "TLS symbol {} is outside a TLS section",
                String::from_utf8_lossy(s.name)
            ));
        }
        if symbols.len() == symbols.capacity() {
            symbols.try_reserve(1).map_err(|error| error.to_string())?;
        }
        symbols.push(s);
    }
    Ok(symbols)
}

#[cfg(test)]
mod tests {
    use super::Names;

    #[test]
    fn repeated_string_table_references_consume_the_name_budget() {
        let mut names = Names(Some(6));
        assert_eq!(names.get(b"id\0", 0).unwrap(), b"id");
        assert_eq!(names.get(b"id\0", 0).unwrap(), b"id");
        assert!(names.get(b"id\0", 0).is_err());
    }
}

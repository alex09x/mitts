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

use super::{Section, Symbol, ABS, STRTAB, UNDEF, XINDEX};

/// STB_GNU_UNIQUE.
const GNU_UNIQUE: u8 = 10;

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

/// The symbols of `table`. `extended` is the `.symtab_shndx` section that holds the
/// section index of each symbol whose `st_shndx` is SHN_XINDEX.
pub(super) fn read_symbols<'a>(
    table: &Section<'a>,
    sections: &[Section<'a>],
    extended: Option<&[u8]>,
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
    for (number, entry) in entries.iter().enumerate() {
        let info = entry[4];
        let raw = u16_at(entry, 6)?;
        let section = if raw == XINDEX {
            extended
                .and_then(|indices| u32_at(indices, 4 * number).ok())
                .ok_or("missing extended section index")?
        } else if u32::from(raw) == ABS & 0xffff {
            ABS
        } else {
            u32::from(raw)
        };
        let s = Symbol {
            name: strings.get(names, u32_at(entry, 0)?)?,
            section,
            value: u64_at(entry, 8)?,
            size: u64_at(entry, 16)?,
            // STB_GNU_UNIQUE, which GCC gives C++ inline variables and static members of
            // templates (`std::piecewise_construct` in libFuzzer), links as STB_GLOBAL, as
            // in LLD; their COMDAT groups keep one copy.
            binding: match info >> 4 {
                GNU_UNIQUE => 1,
                binding => binding,
            },
            visibility: entry[5] & 3,
            kind: info & 15,
        };
        let reserved = raw != XINDEX && raw >= 0xff00;
        if s.section != UNDEF
            && s.section != ABS
            && (reserved || s.section as usize >= sections.len())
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
            && (s.section == ABS || !sections[s.section as usize].thread_local())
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

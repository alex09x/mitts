/*
 * Mitts Build — COFF object input for the Windows linker
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, range, read, u16_at, u32_at, Result};

const MACHINE_AMD64: u16 = 0x8664;
const HEADER_SIZE: usize = 20;
const BIG_HEADER_SIZE: usize = 56;
const SECTION_SIZE: usize = 40;
const SYMBOL_SIZE: usize = 18;
const BIG_SYMBOL_SIZE: usize = 20;
const RELOCATION_SIZE: usize = 10;
const BIGOBJ_MAGIC: [u8; 16] = [
    0xc7, 0xa1, 0xba, 0xd1, 0xee, 0xba, 0xa9, 0x4b, 0xaf, 0x20, 0xfa, 0xf6, 0x6a, 0xa4, 0xdc, 0xb8,
];

#[derive(Debug)]
pub struct Object<'a> {
    pub sections: Vec<Section<'a>>,
    pub symbols: Vec<Option<Symbol<'a>>>,
}

#[derive(Debug)]
pub struct Section<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
    pub size: u32,
    pub characteristics: u32,
    pub relocations: Vec<Relocation>,
    pub comdat: Option<Comdat>,
}

#[derive(Clone, Copy, Debug)]
pub struct Comdat {
    pub selection: u8,
    pub associative_section: u32,
}

#[derive(Debug)]
pub struct Symbol<'a> {
    pub name: &'a [u8],
    pub value: u32,
    pub section: i32,
    pub storage_class: u8,
    pub symbol_type: u16,
    pub weak_fallback: Option<usize>,
}

#[derive(Debug)]
pub struct Relocation {
    pub offset: u32,
    pub symbol: usize,
    pub kind: u16,
}

impl<'a> Object<'a> {
    pub fn is_bigobj(data: &[u8]) -> bool {
        data.starts_with(&[0, 0, 0xff, 0xff]) && data.get(12..28) == Some(BIGOBJ_MAGIC.as_slice())
    }

    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let big = Self::is_bigobj(data);
        let (header_size, symbol_size, section_count, symbols_at, symbol_count) = if big {
            if u16_at(data, 4)? < 2 || u16_at(data, 6)? != MACHINE_AMD64 {
                return Err("expected an AMD64 COFF bigobj version 2 or later".into());
            }
            (
                BIG_HEADER_SIZE,
                BIG_SYMBOL_SIZE,
                index(u64::from(u32_at(data, 44)?))?,
                index(u64::from(u32_at(data, 48)?))?,
                index(u64::from(u32_at(data, 52)?))?,
            )
        } else {
            if u16_at(data, 0)? != MACHINE_AMD64 {
                return Err("expected an AMD64 COFF object".into());
            }
            if u16_at(data, 16)? != 0 {
                return Err("expected a COFF object without an optional header".into());
            }
            (
                HEADER_SIZE,
                SYMBOL_SIZE,
                usize::from(u16_at(data, 2)?),
                index(u64::from(u32_at(data, 8)?))?,
                index(u64::from(u32_at(data, 12)?))?,
            )
        };
        let section_bytes = section_count
            .checked_mul(SECTION_SIZE)
            .ok_or("COFF section table overflows")?;
        let sections = &data[range(header_size, section_bytes, data.len())?];
        let symbol_bytes = symbol_count
            .checked_mul(symbol_size)
            .ok_or("COFF symbol table overflows")?;
        let symbol_table = &data[range(symbols_at, symbol_bytes, data.len())?];
        let strings_at = symbols_at
            .checked_add(symbol_bytes)
            .ok_or("COFF string table offset overflows")?;
        let strings = if symbols_at == 0 && symbol_count == 0 {
            &[][..]
        } else {
            let size = index(u64::from(u32_at(data, strings_at)?))?;
            if size == 0 {
                // llvm-cvtres uses zero for an empty string table.
                &[][..]
            } else if size < 4 {
                return Err("invalid COFF string table".into());
            } else {
                &data[range(strings_at, size, data.len())?]
            }
        };
        let mut symbols = Vec::with_capacity(symbol_count);
        let mut comdats = vec![None; section_count];
        let mut position = 0;
        while position < symbol_count {
            let offset = position * symbol_size;
            let entry = &symbol_table[offset..offset + symbol_size];
            let class_at = if big { 18 } else { 16 };
            let auxiliary = usize::from(entry[class_at + 1]);
            if auxiliary >= symbol_count - position {
                return Err("COFF auxiliary symbols exceed the symbol table".into());
            }
            let section = if big {
                i32::from_le_bytes(read(entry, 12)?)
            } else {
                let raw = u16_at(entry, 12)?;
                if raw > 0xfeff {
                    i32::from(raw as i16)
                } else {
                    i32::from(raw)
                }
            };
            if section > 0 && section as usize > section_count {
                return Err("COFF symbol has an invalid section".into());
            }
            if entry[class_at] == 3 && section > 0 && auxiliary > 0 {
                let aux = &symbol_table[offset + symbol_size..offset + symbol_size * 2];
                let selection = aux[14];
                if selection != 0 {
                    let number = u32::from(u16_at(aux, 12)?) | (u32::from(u16_at(aux, 16)?) << 16);
                    let slot = &mut comdats[section as usize - 1];
                    if slot
                        .replace(Comdat {
                            selection,
                            associative_section: number,
                        })
                        .is_some()
                    {
                        return Err("multiple COFF section definitions".into());
                    }
                }
            }
            let weak_fallback = if entry[class_at] == 105 {
                if auxiliary != 1 || section != 0 {
                    return Err("invalid COFF weak external symbol".into());
                }
                let aux = &symbol_table[offset + symbol_size..offset + symbol_size * 2];
                let search = u32_at(aux, 4)?;
                if !matches!(search, 1..=3) {
                    return Err(format!("unsupported COFF weak search type {search}"));
                }
                Some(u32_at(aux, 0)? as usize)
            } else {
                None
            };
            symbols.push(Some(Symbol {
                name: symbol_name(entry, strings)?,
                value: u32_at(entry, 8)?,
                section,
                storage_class: entry[class_at],
                symbol_type: u16_at(entry, class_at - 2)?,
                weak_fallback,
            }));
            symbols.extend((0..auxiliary).map(|_| None));
            position += 1 + auxiliary;
        }
        for symbol in symbols.iter().flatten() {
            if let Some(fallback) = symbol.weak_fallback {
                if !matches!(symbols.get(fallback), Some(Some(_))) {
                    return Err("COFF weak external has an invalid fallback symbol".into());
                }
            }
        }
        let mut result = Vec::with_capacity(section_count);
        for (section_index, header) in sections.as_chunks::<SECTION_SIZE>().0.iter().enumerate() {
            let name = section_name(header, strings)?;
            let size = index(u64::from(u32_at(header, 16)?))?;
            let offset = index(u64::from(u32_at(header, 20)?))?;
            if size != 0 && offset == 0 && u32_at(header, 36)? & 0x80 == 0 {
                return Err("initialized COFF section has no file contents".into());
            }
            let contents = if size == 0 || offset == 0 {
                &[][..]
            } else {
                &data[range(offset, size, data.len())?]
            };
            let mut relocation_count = usize::from(u16_at(header, 32)?);
            let mut relocation_at = index(u64::from(u32_at(header, 24)?))?;
            if u32_at(header, 36)? & 0x0100_0000 != 0 {
                if relocation_count != u16::MAX as usize {
                    return Err("invalid extended COFF relocation count".into());
                }
                let first = &data[range(relocation_at, RELOCATION_SIZE, data.len())?];
                let count = index(u64::from(u32_at(first, 0)?))?;
                if count <= u16::MAX as usize || u32_at(first, 4)? != 0 || u16_at(first, 8)? != 0 {
                    return Err("invalid extended COFF relocation marker".into());
                }
                relocation_count = count - 1;
                relocation_at = relocation_at
                    .checked_add(RELOCATION_SIZE)
                    .ok_or("COFF relocation offset overflows")?;
            }
            let bytes = relocation_count
                .checked_mul(RELOCATION_SIZE)
                .ok_or("COFF relocation table overflows")?;
            let records = &data[range(relocation_at, bytes, data.len())?];
            let mut relocations = Vec::with_capacity(relocation_count);
            for record in records.as_chunks::<RELOCATION_SIZE>().0 {
                let symbol = index(u64::from(u32_at(record, 4)?))?;
                if !matches!(symbols.get(symbol), Some(Some(_))) {
                    return Err("COFF relocation has an invalid symbol index".into());
                }
                relocations.push(Relocation {
                    offset: u32_at(record, 0)?,
                    symbol,
                    kind: u16_at(record, 8)?,
                });
            }
            result.push(Section {
                name,
                data: contents,
                size: u32_at(header, 16)?,
                characteristics: u32_at(header, 36)?,
                relocations,
                comdat: comdats[section_index],
            });
        }
        Ok(Self {
            sections: result,
            symbols,
        })
    }
}

fn symbol_name<'a>(entry: &'a [u8], strings: &'a [u8]) -> Result<&'a [u8]> {
    if entry[..4] == [0; 4] {
        return string_at(strings, u32_at(entry, 4)? as usize);
    }
    Ok(short_name(&entry[..8]))
}

fn section_name<'a>(entry: &'a [u8], strings: &'a [u8]) -> Result<&'a [u8]> {
    let name = short_name(&entry[..8]);
    if let Some(offset) = name.strip_prefix(b"/") {
        let offset = std::str::from_utf8(offset)
            .map_err(|_| "invalid COFF section-name offset")?
            .parse::<usize>()
            .map_err(|_| "invalid COFF section-name offset")?;
        return string_at(strings, offset);
    }
    Ok(name)
}

fn short_name(name: &[u8]) -> &[u8] {
    &name[..name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name.len())]
}

fn string_at(strings: &[u8], offset: usize) -> Result<&[u8]> {
    if offset < 4 {
        return Err("invalid COFF string offset".into());
    }
    let rest = strings.get(offset..).ok_or("invalid COFF string offset")?;
    let end = rest
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("unterminated COFF string")?;
    Ok(&rest[..end])
}

#[cfg(test)]
mod tests;

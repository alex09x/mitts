/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::ops::Range;

use crate::bytes::{index, range, read, Result};
use crate::input_file::ArchiveSource;
use crate::symbol_name::{SymbolMap, SymbolName, SymbolNames};

pub const MAGIC: &[u8] = b"!<arch>\n";
pub const THIN: &[u8] = b"!<thin>\n";
const HEADER: usize = 60;

pub struct Member<'a> {
    pub name: &'a [u8],
    pub payload: Range<usize>,
    pub exports: Vec<usize>,
}

pub struct IndexEntry<'a> {
    pub name: SymbolName<'a>,
    pub member: usize,
}

pub struct Archive<'a> {
    pub members: Vec<Member<'a>>,
    pub index: Vec<IndexEntry<'a>>,
    definitions: SymbolMap<'a, ProviderSlots>,
    alternates: Vec<Vec<usize>>,
}

#[derive(Clone, Copy)]
enum ProviderSlots {
    Single(usize),
    Multiple(usize),
}

impl Archive<'_> {
    pub fn providers<'a>(&'a self, name: SymbolName<'a>) -> Option<&'a [usize]> {
        match self.definitions.get(&name)? {
            ProviderSlots::Single(slot) => Some(std::slice::from_ref(slot)),
            ProviderSlots::Multiple(list) => Some(&self.alternates[*list]),
        }
    }
}

struct MemberHeader {
    at: usize,
    name: [u8; 16],
    payload: Range<usize>,
}

pub fn first_elf_header(source: &mut ArchiveSource<'_>) -> Result<Option<[u8; 20]>> {
    let mut at = MAGIC.len();
    while at < source.len() {
        let header_range = range(at, HEADER, source.len())?;
        let header = source.read::<HEADER>(at)?;
        if &header[58..60] != b"`\n" {
            return Err(format!("invalid archive member header at byte {at}"));
        }
        let payload = range(header_range.end, decimal(&header[48..58])?, source.len())?;
        if !matches!(trim_spaces(&header[..16]), b"/" | b"/SYM64/" | b"//") && payload.len() >= 20 {
            let identification = source.read::<20>(payload.start)?;
            if identification.starts_with(b"\x7fELF") {
                return Ok(Some(identification));
            }
        }
        at = payload.end.saturating_add(payload.end % 2);
    }
    Ok(None)
}

pub struct Directory<'a> {
    headers: Vec<MemberHeader>,
    names: Option<Cow<'a, [u8]>>,
    symbols: Option<(Cow<'a, [u8]>, usize)>,
}

impl<'a> Directory<'a> {
    pub fn read(source: &mut ArchiveSource<'a>) -> Result<Self> {
        let mut headers = Vec::new();
        let mut name_table = None;
        let mut symbol_table = None;
        let mut at = MAGIC.len();
        let len = source.len();
        while at < len {
            let header_range = range(at, HEADER, len)?;
            let header = source.read::<HEADER>(at)?;
            if &header[58..60] != b"`\n" {
                return Err(format!("invalid archive member header at byte {at}"));
            }
            let payload = range(header_range.end, decimal(&header[48..58])?, len)?;
            let end = payload.end;
            let name = trim_spaces(&header[..16]);
            if let Some(width) = match name {
                b"/" => Some(4),
                b"/SYM64/" => Some(8),
                _ => None,
            } {
                if symbol_table.is_some() {
                    return Err("duplicate archive symbol index".into());
                }
                symbol_table = Some((source.bytes(payload)?, width));
            } else if name == b"//" {
                if name_table.is_some() {
                    return Err("duplicate archive name table".into());
                }
                name_table = Some(source.bytes(payload)?);
            } else {
                headers.push(MemberHeader {
                    at,
                    name: read(&header, 0)?,
                    payload,
                });
            }
            at = end;
            if !at.is_multiple_of(2) {
                if at == len || source.read::<1>(at)? != *b"\n" {
                    return Err("invalid archive member padding".into());
                }
                at += 1;
            }
        }
        Ok(Self {
            headers,
            names: name_table,
            symbols: symbol_table,
        })
    }

    pub fn index(&self, symbols: &SymbolNames) -> Result<Archive<'_>> {
        let names = self
            .names
            .as_deref()
            .map(read_name_table)
            .transpose()?
            .unwrap_or_default();
        let mut members = Vec::with_capacity(self.headers.len());
        for header in &self.headers {
            members.push(Member {
                name: member_name(trim_spaces(&header.name), &names)?,
                payload: header.payload.clone(),
                exports: Vec::new(),
            });
        }
        let mut definitions = SymbolMap::default();
        let mut alternates = Vec::<Vec<usize>>::new();
        let mut symbol_index = Vec::new();
        if let Some((bytes, width)) = &self.symbols {
            let mut recent = None;
            visit_index_symbols(bytes, *width, |name, offset| {
                let number = match recent {
                    Some((previous, number)) if previous == offset => number,
                    _ => self
                        .headers
                        .binary_search_by_key(&offset, |header| header.at)
                        .map_err(|_| {
                            format!("archive symbol index points outside a member header: {offset}")
                        })?,
                };
                recent = Some((offset, number));
                let slot = symbol_index.len();
                members[number].exports.push(slot);
                let name = symbols.key(name);
                let providers = definitions
                    .entry(name)
                    .or_insert(ProviderSlots::Single(slot));
                match *providers {
                    ProviderSlots::Single(first) if first != slot => {
                        *providers = ProviderSlots::Multiple(alternates.len());
                        alternates.push(vec![first, slot]);
                    }
                    ProviderSlots::Single(_) => {}
                    ProviderSlots::Multiple(list) => alternates[list].push(slot),
                }
                symbol_index.push(IndexEntry {
                    name,
                    member: number,
                });
                Ok(())
            })?;
        } else if !members.is_empty() {
            return Err("archive has no GNU symbol index (add one with ar s)".into());
        }
        Ok(Archive {
            members,
            index: symbol_index,
            definitions,
            alternates,
        })
    }
}

fn trim_spaces(mut field: &[u8]) -> &[u8] {
    while field.last() == Some(&b' ') {
        field = &field[..field.len() - 1];
    }
    field
}

fn decimal(field: &[u8]) -> Result<usize> {
    let digits = trim_spaces(field);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err("invalid archive decimal field".into());
    }
    digits.iter().try_fold(0usize, |n, &b| {
        n.checked_mul(10)
            .and_then(|n| n.checked_add(usize::from(b - b'0')))
            .ok_or_else(|| "archive decimal field overflows".into())
    })
}

fn read_name_table(mut bytes: &[u8]) -> Result<BTreeMap<usize, &[u8]>> {
    let mut names = BTreeMap::new();
    let mut offset = 0;
    while !bytes.is_empty() && bytes != b"\n" {
        let end = bytes
            .windows(2)
            .position(|pair| pair == b"/\n")
            .filter(|end| *end != 0)
            .ok_or("invalid long archive member name")?;
        names.insert(offset, &bytes[..end]);
        offset += end + 2;
        bytes = &bytes[end + 2..];
    }
    Ok(names)
}

fn member_name<'a>(field: &'a [u8], table: &BTreeMap<usize, &'a [u8]>) -> Result<&'a [u8]> {
    if let Some(offset) = field.strip_prefix(b"/") {
        let offset = decimal(offset)?;
        return table
            .get(&offset)
            .copied()
            .ok_or_else(|| format!("archive name offset {offset} does not point to a name"));
    }
    if field.is_empty() || field.starts_with(b"#1/") {
        return Err("expected a GNU archive member name".into());
    }
    Ok(field.strip_suffix(b"/").unwrap_or(field))
}

fn visit_index_symbols<'a>(
    bytes: &'a [u8],
    width: usize,
    mut visit: impl FnMut(&'a [u8], usize) -> Result<()>,
) -> Result<()> {
    let read_index = |offset| -> Result<u64> {
        match width {
            4 => Ok(u64::from(u32::from_be_bytes(read(bytes, offset)?))),
            _ => Ok(u64::from_be_bytes(read(bytes, offset)?)),
        }
    };
    let count = index(read_index(0)?)?;
    let offsets_size = count
        .checked_mul(width)
        .ok_or("archive symbol count overflows")?;
    let mut names = &bytes[range(width, offsets_size, bytes.len())?.end..];
    for slot in 0..count {
        let offset = index(read_index(width * (slot + 1))?)?;
        let name =
            CStr::from_bytes_until_nul(names).map_err(|_| "unterminated archive symbol name")?;
        if name.is_empty() {
            return Err("empty symbol in archive index".into());
        }
        visit(name.to_bytes(), offset)?;
        names = &names[name.to_bytes_with_nul().len()..];
    }
    Ok(())
}

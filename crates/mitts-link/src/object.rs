/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod allocation_sizes;
mod payload;
mod relocations;
mod selected;
mod symbols;

pub use allocation_sizes::{
    probe_allocation_sizes, saved_allocation_sizes, PaddingMask, PADDING_MASK_BYTES,
};
use payload::{section_name_range, section_payload};
pub use relocations::{RelocationTable, RelocationTables};
use std::ops::Range;

pub use selected::{ObjectRead, SelectedObject};
use symbols::{read_symbols, Names};

use crate::bytes::{index, range, read, u16_at, u32_at, u64_at, Result};
use crate::groups::{self, Group};

pub const WRITE: u64 = 1;
pub const ALLOC: u64 = 2;
pub const EXEC: u64 = 4;
pub const RETAIN: u64 = 0x20_0000; // SHF_GNU_RETAIN
pub const PROGBITS: u32 = 1;
pub const NOBITS: u32 = 8;
pub const NOTE: u32 = 7;
pub const INIT_ARRAY: u32 = 14;
pub const FINI_ARRAY: u32 = 15;
pub const PREINIT_ARRAY: u32 = 16;
const SYMTAB: u32 = 2;
const STRTAB: u32 = 3;
const RELA: u32 = 4;
const REL: u32 = 9;
/// SHT_SYMTAB_SHNDX: the section indices of symbols whose `st_shndx` is SHN_XINDEX.
const SYMTAB_SHNDX: u32 = 18;
pub const UNDEF: u32 = 0;
/// SHN_ABS, kept above every real section index: with extended numbering an object can
/// have a section 0xfff1. Its low 16 bits are the ELF value.
pub const ABS: u32 = 0xffff_fff1;
/// SHN_XINDEX: the real value is kept elsewhere (extended section numbering).
const XINDEX: u16 = 0xffff;
pub const PROOF_NAME_BYTES: usize = 4 * 1024 * 1024;

pub struct Section<'a> {
    pub name: &'a [u8],
    pub kind: u32,
    pub discarded: bool,
    metadata_relocations: bool,
    pub flags: u64,
    pub align: u64,
    pub size: u64,
    pub data: &'a [u8],
    pub(crate) link: usize,
    pub(crate) info: usize,
    pub(crate) entsize: u64,
}

impl Section<'_> {
    pub fn allocated(&self) -> bool {
        !self.discarded && self.flags & ALLOC != 0
    }

    pub fn thread_local(&self) -> bool {
        self.flags & crate::tls::FLAG != 0
    }

    pub fn rust_metadata(&self) -> bool {
        !self.discarded && !self.allocated() && self.name == b".rustc"
    }
}

pub struct Symbol<'a> {
    pub name: &'a [u8],
    /// The section index, from `.symtab_shndx` when the object has 0xff00 sections or more.
    pub section: u32,
    pub value: u64,
    pub size: u64,
    pub binding: u8,
    pub visibility: u8,
    pub kind: u8,
}

pub struct Relocation {
    pub section: usize,
    pub offset: u64,
    pub kind: u32,
    pub symbol: usize,
    pub addend: i64,
}

pub struct Object<'a> {
    pub sections: Vec<Section<'a>>,
    pub symbols: Vec<Symbol<'a>>,
    pub relocations: RelocationTables<'a>,
    pub groups: Vec<Group<'a>>,
}

#[derive(Clone, Copy)]
enum ParseMode {
    Link,
    Proof,
    Prepare,
}

struct SectionTable {
    range: Range<usize>,
    names: usize,
}

impl SectionTable {
    /// The section header table of an object whose bytes are all in `data`.
    fn read(data: &[u8], object_size: usize) -> Result<Self> {
        Self::read_with(data, object_size, |start| read::<64>(data, start))
    }

    /// The section header table described by the ELF header. With 0xff00 sections or
    /// more (extended section numbering, as in large Rust test objects), the count and
    /// the name table index live in the first section header, which `first` reads from
    /// the given file offset.
    fn read_with(
        header: &[u8],
        object_size: usize,
        first: impl FnOnce(usize) -> Result<[u8; 64]>,
    ) -> Result<Self> {
        if read::<7>(header, 0)? != *b"\x7fELF\x02\x01\x01"
            || u16_at(header, 16)? != 1
            || u16_at(header, 18)? != 62
            || u32_at(header, 20)? != 1
        {
            return Err("expected an ELF64 little-endian x86-64 relocatable object".into());
        }
        let start = index(u64_at(header, 40)?)?;
        let mut count = usize::from(u16_at(header, 60)?);
        let mut names = usize::from(u16_at(header, 62)?);
        if start == 0 || u16_at(header, 58)? != 64 {
            return Err("unsupported ELF section header table".into());
        }
        if count == 0 || names == usize::from(XINDEX) {
            let zero = first(start)?;
            if count == 0 {
                count = index(u64_at(&zero, 32)?)?;
            }
            if names == usize::from(XINDEX) {
                names = u32_at(&zero, 40)? as usize;
            }
        }
        if count == 0 || names == 0 || names >= count {
            return Err("unsupported ELF section header table".into());
        }
        let bytes = count
            .checked_mul(64)
            .ok_or("ELF section header table overflows")?;
        Ok(Self {
            range: range(start, bytes, object_size)?,
            names,
        })
    }
}

pub fn nonoverlapping_section_ranges(data: &[u8]) -> Option<Vec<Range<usize>>> {
    let table = SectionTable::read(data, data.len()).ok()?;
    section_ranges(&table, data.get(table.range.clone())?, data.len())
}

fn section_ranges(table: &SectionTable, headers: &[u8], size: usize) -> Option<Vec<Range<usize>>> {
    let mut occupied = vec![0..64, table.range.clone()];
    let (headers, _) = headers.as_chunks::<64>();
    let mut ranges = Vec::with_capacity(headers.len());
    for header in headers {
        let kind = u32_at(header, 4).ok()?;
        let payload = if kind == NOBITS || kind == 0 {
            0..0
        } else {
            range(
                index(u64_at(header, 24).ok()?).ok()?,
                index(u64_at(header, 32).ok()?).ok()?,
                size,
            )
            .ok()?
        };
        if !payload.is_empty() {
            occupied.push(payload.clone());
        }
        ranges.push(payload);
    }
    occupied.sort_unstable_by_key(|span| span.start);
    occupied
        .windows(2)
        .all(|pair| pair[0].end <= pair[1].start)
        .then_some(ranges)
}

pub fn for_each_observed_range(
    data: &[u8],
    keep_rustc: bool,
    mut observe: impl FnMut(Range<usize>) -> bool,
) -> Result<()> {
    let table = SectionTable::read(data, data.len())?;
    let (headers, _) = data[table.range.clone()].as_chunks::<64>();
    if !observe(0..64) || !observe(table.range) {
        return Ok(());
    }
    let names = if keep_rustc {
        &data[section_name_range(headers, table.names, data.len())?]
    } else {
        &[]
    };
    for header in headers {
        let range = section_payload(header, headers, data.len(), names)?;
        if !range.is_empty() && !observe(range) {
            break;
        }
    }
    Ok(())
}

impl<'a> Object<'a> {
    pub fn discards_symbol(&self, symbol: &Symbol<'_>) -> bool {
        !matches!(symbol.section, UNDEF | ABS)
            && self
                .sections
                .get(symbol.section as usize)
                .is_some_and(|section| section.discarded)
    }

    pub fn valid_rust_metadata(&self, section: usize) -> bool {
        let data = &self.sections[section];
        data.rust_metadata()
            && data.flags & !(RETAIN | groups::MEMBER) == 0
            && data.kind == PROGBITS
            && data.size == data.data.len() as u64
            && data.align.is_power_of_two()
            && data.align <= 4096
            && !data.metadata_relocations
    }

    pub fn parse(data: &'a [u8]) -> Result<Self> {
        Self::parse_with_mode(data, ParseMode::Link, false)
    }

    pub fn parse_with_metadata(data: &'a [u8], keep_rustc: bool) -> Result<Self> {
        if keep_rustc {
            Self::parse_with_mode(data, ParseMode::Link, true)
        } else {
            Self::parse(data)
        }
    }

    pub fn parse_for_proof(data: &'a [u8], keep_rustc: bool) -> Result<Self> {
        Self::parse_with_mode(data, ParseMode::Proof, keep_rustc)
    }

    pub fn parse_for_preparation(data: &'a [u8], keep_rustc: bool) -> Result<Self> {
        Self::parse_with_mode(data, ParseMode::Prepare, keep_rustc)
    }

    fn parse_with_mode(data: &'a [u8], mode: ParseMode, keep_rustc: bool) -> Result<Self> {
        let table = SectionTable::read(data, data.len())?;
        Self::parse_sections(
            &data[table.range],
            table.names,
            data.len(),
            mode,
            keep_rustc,
            |range| data.get(range),
        )
    }

    fn parse_sections(
        table: &[u8],
        names: usize,
        object_size: usize,
        mode: ParseMode,
        keep_rustc: bool,
        payload: impl Fn(Range<usize>) -> Option<&'a [u8]>,
    ) -> Result<Self> {
        let (headers, _) = table.as_chunks::<64>();
        let section_names = payload(section_name_range(headers, names, object_size)?)
            .ok_or("missing section name string table")?;
        let preserved_names = if keep_rustc { section_names } else { &[] };
        let mut sections = Vec::new();
        sections
            .try_reserve_exact(headers.len())
            .map_err(|error| error.to_string())?;
        let mut strings = Names(match mode {
            ParseMode::Link => None,
            ParseMode::Proof => Some(PROOF_NAME_BYTES),
            ParseMode::Prepare => Some(PROOF_NAME_BYTES.min(object_size)),
        });
        // Preparation can encounter members that will never be selected.
        // Charge overlapping payloads separately before expanding any tables.
        let mut remaining_payload = match mode {
            ParseMode::Prepare => Some(object_size),
            ParseMode::Link | ParseMode::Proof => None,
        };
        let mut symbol_table = None;
        for (index, header) in headers.iter().enumerate() {
            let range = section_payload(header, headers, object_size, preserved_names)?;
            if let Some(remaining) = &mut remaining_payload {
                *remaining = remaining
                    .checked_sub(range.len())
                    .ok_or("ELF section payload exceeds the preparation budget")?;
            }
            let data = if range.is_empty() {
                &[]
            } else {
                payload(range).ok_or("missing required ELF section contents")?
            };
            let mut section = Self::section(header, data)?;
            section.name = strings.get(section_names, u32_at(header, 0)?)?;
            validate_section(&section)?;
            if section.kind == SYMTAB && symbol_table.replace(index).is_some() {
                return Err("unsupported symbol table".into());
            }
            sections.push(section);
        }

        let symbols = symbol_table
            .map(|index| {
                let extended = sections
                    .iter()
                    .find(|s| s.kind == SYMTAB_SHNDX && s.link == index)
                    .map(|s| s.data);
                read_symbols(&sections[index], &sections, extended, &mut strings)
            })
            .transpose()?
            .unwrap_or_default();
        let groups = groups::read_groups(&sections, &symbols, symbol_table)?;

        let relocations =
            RelocationTables::read(&mut sections, symbol_table, symbols.len(), keep_rustc)?;
        Ok(Self {
            sections,
            symbols,
            relocations,
            groups,
        })
    }

    fn section(header: &[u8], data: &'a [u8]) -> Result<Section<'a>> {
        Ok(Section {
            name: &[],
            kind: u32_at(header, 4)?,
            discarded: false,
            metadata_relocations: false,
            flags: u64_at(header, 8)?,
            align: u64_at(header, 48)?.max(1),
            size: u64_at(header, 32)?,
            data,
            link: u32_at(header, 40)? as usize,
            info: u32_at(header, 44)? as usize,
            entsize: u64_at(header, 56)?,
        })
    }
}

fn validate_section(s: &Section<'_>) -> Result<()> {
    if s.name == b".note.GNU-stack" && s.flags & EXEC != 0 {
        return Err("executable stack requests are unsupported".into());
    }
    if !s.allocated() {
        if s.thread_local() {
            return Err(format!(
                "TLS section {} must be allocated",
                String::from_utf8_lossy(s.name)
            ));
        }
        return Ok(());
    }
    let optional = RETAIN | groups::MEMBER;
    let supported_flags = ALLOC | WRITE | EXEC | optional | 0x10 | 0x20 | crate::tls::FLAG;
    let unwind = s.name == b".eh_frame";
    let note = s.kind == NOTE
        && match s.name {
            crate::startup::notes::PROPERTY => s.align == 8,
            crate::startup::notes::ABI_TAG => s.align == 4,
            _ => false,
        }
        && s.flags & !optional == ALLOC;
    let array = matches!(s.kind, PREINIT_ARRAY | INIT_ARRAY | FINI_ARRAY)
        && s.flags & !optional == (ALLOC | WRITE)
        && s.size.is_multiple_of(8)
        && matches!(s.entsize, 0 | 8);
    let known =
        matches!(s.kind, PROGBITS | NOBITS) || (unwind && s.kind == 0x7000_0001) || note || array;
    if !known
        || s.flags & !supported_flags != 0
        || s.flags & (WRITE | EXEC) == (WRITE | EXEC)
        || (s.thread_local()
            && (!matches!(s.kind, PROGBITS | NOBITS) || s.flags & (WRITE | EXEC) != WRITE))
        || s.kind == NOBITS && s.flags & WRITE == 0
        || (s.name.starts_with(b".eh_frame")
            && (!unwind || s.flags & !(ALLOC | optional) != 0 || s.kind == NOBITS))
        || !s.align.is_power_of_two()
        || s.align > 4096
    {
        return Err(format!(
            "unsupported allocated section {}",
            String::from_utf8_lossy(s.name)
        ));
    }
    Ok(())
}

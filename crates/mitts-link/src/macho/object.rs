/*
 * Mitts Link — Apple Silicon Mach-O object files and relocation records
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::options::Input;
use crate::bytes::{index, range, read, string, u16_at, u32_at, u64_at, Result};

mod linker_options;
pub(super) mod subsections;

pub(super) const MAGIC: u32 = 0xfeed_facf;
pub(super) const ARM64: u32 = 0x0100_000c;
pub(super) const ZEROFILL: u8 = 1;
pub(super) const THREAD_DATA: u8 = 0x11;
pub(super) const THREAD_BSS: u8 = 0x12;
pub(super) const THREAD_DESCRIPTORS: u8 = 0x13;

pub(super) struct Object {
    pub name: String,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
    pub auto_link: Vec<Vec<u8>>,
    /// `MH_SUBSECTIONS_VIA_SYMBOLS`: symbols mark the only legal cuts.
    pub subsections: bool,
}

pub(super) struct Section {
    pub segment: [u8; 16],
    pub name: [u8; 16],
    pub address: u64,
    pub size: usize,
    pub align: u32,
    pub align_bias: usize,
    pub flags: u32,
    pub data: Vec<u8>,
    pub relocations: Vec<Relocation>,
    pub personalities: Vec<usize>,
    pub frames: Vec<super::eh_frame::Fde>,
}

#[derive(Clone, Copy)]
pub(super) struct Relocation {
    pub offset: usize,
    pub number: usize,
    pub width: usize,
    pub kind: u8,
    pub external: bool,
    pub pc_relative: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SymbolKind {
    Undefined,
    Common { align: u32, retain: bool },
    Absolute,
    Section(usize),
    Debug,
    Unsupported,
}

impl SymbolKind {
    pub(super) fn defines(self) -> bool {
        matches!(
            self,
            Self::Common { .. } | Self::Absolute | Self::Section(_)
        )
    }
}

pub(super) struct Symbol {
    pub name: Vec<u8>,
    pub kind: SymbolKind,
    pub value: u64,
    pub external: bool,
    pub private: bool,
    pub weak: bool,
    /// `N_NO_DEAD_STRIP` or `REFERENCED_DYNAMICALLY` on a section symbol.
    pub no_dead_strip: bool,
    /// `N_ALT_ENTRY`: an entry inside the preceding function.
    pub alt_entry: bool,
}

impl Object {
    pub(super) fn is_macho(bytes: &[u8]) -> bool {
        bytes.starts_with(&MAGIC.to_le_bytes())
    }

    pub(super) fn parse(bytes: &[u8], name: String) -> Result<Self> {
        if u32_at(bytes, 0)? != MAGIC
            || u32_at(bytes, 4)? != ARM64
            || u32_at(bytes, 8)? & 0x00ff_ffff != 0
            || u32_at(bytes, 12)? != 1
        {
            return Err("expected a thin arm64 Mach-O object".into());
        }
        let count = u32_at(bytes, 16)? as usize;
        let commands = &bytes[range(32, u32_at(bytes, 20)? as usize, bytes.len())?];
        if count > commands.len() / 8 {
            return Err("invalid Mach-O load command count".into());
        }
        let mut offset = 0;
        let mut sections = Vec::new();
        let mut table = None;
        let mut auto_link = Vec::new();
        for _ in 0..count {
            let cmd = u32_at(commands, offset)?;
            let len = u32_at(commands, offset + 4)? as usize;
            if len < 8 || !len.is_multiple_of(8) {
                return Err("invalid Mach-O load command size".into());
            }
            let command = &commands[range(offset, len, commands.len())?];
            match cmd {
                0x19 => {
                    let count = u32_at(command, 64)? as usize;
                    if count > 255 - sections.len() {
                        return Err("too many Mach-O input sections".into());
                    }
                    let table = &command[range(72, count * 80, command.len())?];
                    for header in table.as_chunks::<80>().0 {
                        sections.push(Section::parse(header, bytes)?);
                    }
                }
                2 if table.is_some() => return Err("multiple Mach-O symbol tables".into()),
                2 => table = Some(command),
                0x2d => auto_link.push(command.to_vec()),
                _ => {}
            }
            offset += len;
        }
        if offset != commands.len() {
            return Err("incorrect Mach-O load command length".into());
        }
        let symbols = table
            .map(|table| read_symbols(bytes, table, sections.len()))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            name,
            sections,
            symbols,
            auto_link,
            subsections: u32_at(bytes, 24)? & 0x2000 != 0,
        })
    }

    pub(super) fn append_auto_link(&self, output: &mut Vec<Input>) -> Result<()> {
        for command in &self.auto_link {
            linker_options::read(command, output)
                .map_err(|error| format!("{}: {error}", self.name))?;
        }
        Ok(())
    }
}

pub(super) fn arm64_slice(bytes: &[u8]) -> Result<&[u8]> {
    Ok(&bytes[arm64_range(bytes, bytes.len())?])
}

pub(super) fn arm64_range(bytes: &[u8], len: usize) -> Result<std::ops::Range<usize>> {
    arm64_range_at(bytes, len, |offset, out| {
        out.copy_from_slice(&bytes[range(offset, out.len(), bytes.len())?]);
        Ok(())
    })
}

/// Scan a universal header in chunks. A sparse input need not materialize the table.
pub(super) fn arm64_range_at(
    head: &[u8],
    len: usize,
    mut read_at: impl FnMut(usize, &mut [u8]) -> Result<()>,
) -> Result<std::ops::Range<usize>> {
    let Ok(magic) = read::<4>(head, 0) else {
        return Ok(0..len);
    };
    let width = match u32::from_be_bytes(magic) {
        0xcafe_babe => 20,
        0xcafe_babf => 32,
        _ => return Ok(0..len),
    };
    let count = u32::from_be_bytes(read(head, 4)?) as usize;
    let table = range(
        8,
        count
            .checked_mul(width)
            .ok_or("Mach-O fat header overflow")?,
        len,
    )?;
    let mut buffer = [0; 4096];
    let step = buffer.len() / width * width;
    for at in (table.start..table.end).step_by(step) {
        let chunk = &mut buffer[..step.min(table.end - at)];
        read_at(at, chunk)?;
        for entry in chunk.chunks_exact(width) {
            if u32::from_be_bytes(read(entry, 0)?) != ARM64
                || u32::from_be_bytes(read(entry, 4)?) & 0x00ff_ffff != 0
            {
                continue;
            }
            let (offset, size) = if width == 20 {
                (
                    u64::from(u32::from_be_bytes(read(entry, 8)?)),
                    u64::from(u32::from_be_bytes(read(entry, 12)?)),
                )
            } else {
                (
                    u64::from_be_bytes(read(entry, 8)?),
                    u64::from_be_bytes(read(entry, 16)?),
                )
            };
            return range(index(offset)?, index(size)?, len);
        }
    }
    Err("universal Mach-O input has no arm64 slice".into())
}

impl Section {
    pub(super) fn compact_unwind(&self) -> bool {
        self.segment == padded(b"__LD") && self.name == padded(b"__compact_unwind")
    }

    pub(super) fn omitted(&self) -> bool {
        omitted(self.segment, self.name, self.flags)
    }

    pub(super) fn kind(&self) -> u8 {
        self.flags as u8
    }

    fn parse(header: &[u8; 80], bytes: &[u8]) -> Result<Self> {
        let name = read(header, 0)?;
        let segment = read(header, 16)?;
        let address = u64_at(header, 32)?;
        let mut size = index(u64_at(header, 40)?)?;
        let align = u32_at(header, 52)?;
        let flags = u32_at(header, 64)?;
        if align > 14 {
            return Err("unsupported Mach-O section alignment above 16 KiB".into());
        }
        let omitted = omitted(segment, name, flags);
        let mut data = if matches!(flags as u8, ZEROFILL | THREAD_BSS) || omitted {
            Vec::new()
        } else {
            bytes[range(u32_at(header, 48)? as usize, size, bytes.len())?].to_vec()
        };
        let (personalities, frames) = if name == padded(b"__eh_frame") && !omitted {
            let frames = super::eh_frame::scan(&data)?;
            data.truncate(frames.used);
            size = frames.used;
            (frames.personalities, frames.entries)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut relocations = Vec::new();
        if !omitted {
            let count = u32_at(header, 60)? as usize;
            let offset = u32_at(header, 56)? as usize;
            let bytes = &bytes[range(
                offset,
                count
                    .checked_mul(8)
                    .ok_or("Mach-O relocation size overflow")?,
                bytes.len(),
            )?];
            for record in bytes.as_chunks::<8>().0 {
                let at = u32_at(record, 0)?;
                let info = u32_at(record, 4)?;
                let width = 1 << ((info >> 25) & 3);
                if at & 0x8000_0000 != 0 {
                    return Err("scattered Mach-O relocations are unsupported".into());
                }
                range(at as usize, width, size)?;
                relocations.push(Relocation {
                    offset: at as usize,
                    number: (info & 0x00ff_ffff) as usize,
                    width,
                    kind: (info >> 28) as u8,
                    external: info & 0x0800_0000 != 0,
                    pc_relative: info & 0x0100_0000 != 0,
                });
            }
        }
        Ok(Self {
            segment,
            name,
            address,
            size,
            align,
            align_bias: 0,
            flags,
            data,
            relocations,
            personalities,
            frames,
        })
    }
}

fn omitted(segment: [u8; 16], name: [u8; 16], flags: u32) -> bool {
    if segment == padded(b"__LD") && name == padded(b"__compact_unwind") {
        // Clang marks linker-consumed compact unwind records as debug.
        return false;
    }
    flags & 0x0200_0000 != 0
        || segment == padded(b"__DWARF")
        || (segment == padded(b"__LLVM")
            && [padded(b"__bitcode"), padded(b"__cmdline")].contains(&name))
}

fn read_symbols(bytes: &[u8], table: &[u8], sections: usize) -> Result<Vec<Symbol>> {
    let count = u32_at(table, 12)? as usize;
    let records = &bytes[range(
        u32_at(table, 8)? as usize,
        count
            .checked_mul(16)
            .ok_or("Mach-O symbol table size overflow")?,
        bytes.len(),
    )?];
    let names = &bytes[range(
        u32_at(table, 16)? as usize,
        u32_at(table, 20)? as usize,
        bytes.len(),
    )?];
    records
        .as_chunks::<16>()
        .0
        .iter()
        .map(|record| {
            let name = string(names, u32_at(record, 0)?)?.to_vec();
            let kind = record[4];
            let desc = u16_at(record, 6)?;
            let value = u64_at(record, 8)?;
            let kind = if kind & 0xe0 != 0 {
                SymbolKind::Debug
            } else {
                match kind & 0x0e {
                    0 if value == 0 => SymbolKind::Undefined,
                    0 if kind & 1 != 0 => {
                        let explicit = u32::from((desc >> 8) & 0xf);
                        let align = if explicit == 0 {
                            (64 - (value - 1).leading_zeros()).min(15)
                        } else {
                            explicit
                        };
                        SymbolKind::Common {
                            align,
                            retain: desc & 0x30 != 0,
                        }
                    }
                    0 => return Err("Mach-O common symbol is not external".into()),
                    2 => SymbolKind::Absolute,
                    0x0e if record[5] > 0 && usize::from(record[5]) <= sections => {
                        SymbolKind::Section(usize::from(record[5]) - 1)
                    }
                    0x0e => return Err("Mach-O symbol references an invalid section".into()),
                    _ => SymbolKind::Unsupported,
                }
            };
            Ok(Symbol {
                name,
                kind,
                value,
                external: record[4] & 1 != 0,
                private: record[4] & 0x10 != 0,
                weak: match kind {
                    SymbolKind::Undefined => desc & 0x40 != 0,
                    _ => desc & 0x80 != 0,
                },
                no_dead_strip: desc & 0x30 != 0 && matches!(kind, SymbolKind::Section(_)),
                alt_entry: desc & 0x200 != 0,
            })
        })
        .collect()
}

pub(super) fn padded(name: &[u8]) -> [u8; 16] {
    let mut padded = [0; 16];
    padded[..name.len()].copy_from_slice(name);
    padded
}

pub(super) fn label(name: &[u8]) -> String {
    let end = name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).into_owned()
}

/*
 * Mitts Link — AMD64 ELF thread-local storage layout
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use crate::gc::LiveSections;
use crate::image::{align, place_section, put, Image, Placement, SectionHeaders, EHDR, PHDR};
use crate::link::LinkTarget;
use crate::object::{Object, Symbol, ABS, NOBITS};
use crate::shared::Library;

pub const FLAG: u64 = 0x400; // SHF_TLS
pub const SYMBOL: u8 = 6; // STT_TLS
pub const DTPMOD64: u32 = 16;
pub const DTPOFF64: u32 = 17;
pub const TPOFF64: u32 = 18;
pub const TLSGD: u32 = 19;
pub const TLSLD: u32 = 20;
pub const DTPOFF32: u32 = 21;
pub const GOTTPOFF: u32 = 22;
pub const TPOFF32: u32 = 23;

impl LinkTarget<'_> {
    pub fn is_tls(self, objects: &[Object<'_>], libraries: &[Library<'_>]) -> bool {
        match self {
            Self::Defined(object, symbol) => {
                let object = &objects[object];
                let index = object.symbols[symbol].section;
                index != ABS && object.sections[index as usize].thread_local()
            }
            Self::External(binding) => binding.kind(libraries, objects) == SYMBOL,
            _ => false,
        }
    }

    pub fn tls_offset(self, image: &Image, objects: &[Object<'_>]) -> Result<u64> {
        let Self::Defined(object, symbol) = self else {
            return Err("TLS offset requires a defined executable symbol".into());
        };
        let symbol = &objects[object].symbols[symbol];
        let section = symbol.section as usize;
        if symbol.section == ABS || !objects[object].sections[section].thread_local() {
            return Err("TLS offset requires a TLS input section".into());
        }
        let layout = image
            .tls
            .as_ref()
            .ok_or("missing executable TLS template")?;
        let place =
            image.sections[object][section].ok_or("TLS symbol is outside the load image")?;
        layout.symbol_offset(image.base, place, symbol)
    }

    pub fn thread_offset(self, image: &Image, objects: &[Object<'_>]) -> Result<i64> {
        let offset = self.tls_offset(image, objects)?;
        if image.machine() == crate::elf::Machine::RiscV64 {
            return i64::try_from(offset).map_err(|_| "TLS offset exceeds signed 64 bits".into());
        }
        if image.machine() == crate::elf::Machine::AArch64 {
            let tls = image
                .tls
                .as_ref()
                .ok_or("missing executable TLS template")?;
            return i64::try_from(tls.aarch64_thread_offset(offset)?)
                .map_err(|_| "TLS offset exceeds signed 64 bits".into());
        }
        image
            .tls
            .as_ref()
            .ok_or("missing executable TLS template")?
            .thread_offset(offset)
    }
}

pub struct Tls {
    initialized: Vec<(usize, usize)>,
    zeroed: Vec<(usize, usize)>,
    initialized_align: u64,
    zeroed_align: u64,
    start: u64,
    file_end: u64,
    zero_start: u64,
    memory_end: u64,
}

impl Tls {
    pub fn plan(objects: &[Object<'_>], live: Option<&LiveSections>) -> Option<Self> {
        let mut layout = Self {
            initialized: Vec::new(),
            zeroed: Vec::new(),
            initialized_align: 1,
            zeroed_align: 1,
            start: 0,
            file_end: 0,
            zero_start: 0,
            memory_end: 0,
        };
        for (oid, object) in objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if !section.thread_local()
                    || !section.allocated()
                    || live.is_some_and(|mask| !mask.contains(oid, sid))
                {
                    continue;
                }
                if section.kind == NOBITS {
                    layout.zeroed_align = layout.zeroed_align.max(section.align);
                    layout.zeroed.push((oid, sid));
                } else {
                    layout.initialized_align = layout.initialized_align.max(section.align);
                    layout.initialized.push((oid, sid));
                }
            }
        }
        (!layout.initialized.is_empty() || !layout.zeroed.is_empty()).then_some(layout)
    }

    pub fn place(
        &mut self,
        cursor: u64,
        base: u64,
        objects: &[Object<'_>],
        placements: &mut [Vec<Option<Placement>>],
    ) -> Result<u64> {
        self.start = align(cursor, self.alignment())?;
        self.file_end = place_members(&self.initialized, self.start, base, objects, placements)?;
        self.zero_start = align(self.file_end, self.zeroed_align)?;
        self.memory_end = place_members(&self.zeroed, self.zero_start, base, objects, placements)?;
        // The loader zero-fills .tbss in every thread's own block. It doesn't
        // occupy file bytes or reserve a range in the process-wide image.
        Ok(self.file_end)
    }

    pub fn symbol_offset(&self, base: u64, place: Placement, symbol: &Symbol<'_>) -> Result<u64> {
        if symbol
            .value
            .checked_add(symbol.size)
            .is_none_or(|end| end > place.size)
        {
            return Err(format!(
                "TLS symbol {} is outside its input section",
                String::from_utf8_lossy(symbol.name)
            ));
        }
        let position = place
            .address
            .checked_sub(base)
            .and_then(|position| position.checked_sub(self.start))
            .ok_or("TLS symbol is outside the TLS template")?;
        Ok(position + symbol.value)
    }

    pub fn thread_offset(&self, symbol_offset: u64) -> Result<i64> {
        // AMD64 uses TLS variant II. The executable's aligned TLS block sits
        // immediately before the thread pointer.
        let block = align(self.memory_end - self.start, self.alignment())?;
        let distance = block
            .checked_sub(symbol_offset)
            .ok_or("TLS symbol is outside the thread block")?;
        Ok(-i64::try_from(distance).map_err(|_| "TLS offset exceeds 64 bits")?)
    }

    pub(crate) fn aarch64_thread_offset(&self, symbol_offset: u64) -> Result<u64> {
        // AArch64's executable TLS block follows the loader's two-word TCB.
        align(16, self.alignment())?
            .checked_add(symbol_offset)
            .ok_or_else(|| "TLS offset exceeds 64 bits".into())
    }

    pub fn section_count(&self) -> usize {
        usize::from(!self.initialized.is_empty()) + usize::from(!self.zeroed.is_empty())
    }

    pub fn section_index(&self, first: usize, zeroed: bool) -> usize {
        first + usize::from(zeroed && !self.initialized.is_empty())
    }

    pub fn write(&self, bytes: &mut [u8], index: usize, base: u64, sections: &mut SectionHeaders) {
        let at = EHDR + index * PHDR;
        put(bytes, at, 7u32.to_le_bytes()); // PT_TLS
        put(bytes, at + 4, 4u32.to_le_bytes()); // PF_R
        put(bytes, at + 8, self.start.to_le_bytes());
        put(bytes, at + 16, (base + self.start).to_le_bytes());
        put(bytes, at + 24, (base + self.start).to_le_bytes());
        put(bytes, at + 32, (self.file_end - self.start).to_le_bytes());
        put(bytes, at + 40, (self.memory_end - self.start).to_le_bytes());
        put(bytes, at + 48, self.alignment().to_le_bytes());
        if !self.initialized.is_empty() {
            sections.add(
                b".tdata",
                1,
                3 | FLAG,
                self.start,
                self.file_end - self.start,
                self.initialized_align,
            );
        }
        if !self.zeroed.is_empty() {
            sections.add(
                b".tbss",
                NOBITS,
                3 | FLAG,
                self.zero_start,
                self.memory_end - self.zero_start,
                self.zeroed_align,
            );
        }
    }

    fn alignment(&self) -> u64 {
        self.initialized_align.max(self.zeroed_align)
    }
}

fn place_members(
    members: &[(usize, usize)],
    mut cursor: u64,
    base: u64,
    objects: &[Object<'_>],
    placements: &mut [Vec<Option<Placement>>],
) -> Result<u64> {
    for &(object, section) in members {
        cursor = place_section(
            cursor,
            base,
            &objects[object].sections[section],
            &mut placements[object][section],
        )?;
    }
    Ok(cursor)
}

/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod aarch64_errata;
mod padding;
mod rust_metadata;
mod section_headers;
mod segments;

use crate::bytes::{index, range, Result};
use crate::elf::ElfHeader;
use crate::object::{Object, Section, EXEC, NOBITS, WRITE};
use crate::pie::Pie;
use crate::startup::{Location, Startup};
use crate::tls::Tls;
use crate::unwind::Unwind;
pub(crate) use aarch64_errata::a53_code_start;
pub(crate) use padding::{
    resizable, PaddedSection, PaddingBounds, PlacementOptions, ReflowCandidate,
};
use rust_metadata::RustMetadata;
pub use section_headers::SectionHeaders;
pub use segments::place_section;
use segments::Segment;

const STATIC_BASE: u64 = 0x400000;
const MAX_FILE_SIZE: u64 = 512 * 1024 * 1024;
const MAX_IMAGE_SIZE: u64 = 1 << 31;
pub const EHDR: usize = 64;
pub const PHDR: usize = 56;
const STACK: u32 = 0x6474_e551;

#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub address: u64,
    pub offset: Option<usize>,
    pub size: u64,
}

pub struct Image {
    pub sections: Vec<Vec<Option<Placement>>>,
    pub(crate) padded_sections: Vec<PaddedSection>,
    pub(crate) reflow: Option<ReflowCandidate>,
    segments: Vec<Segment>,
    header: ElfHeader,
    fix_a53_843419: bool,
    pub base: u64,
    pub got_offset: Option<usize>,
    got_size: u64,
    pub plt_offset: Option<usize>,
    plt_size: u64,
    pub tls: Option<Tls>,
    pub rust_metadata: Option<RustMetadata>,
    pub bytes: Vec<u8>,
}

impl Image {
    pub(crate) fn machine(&self) -> crate::elf::Machine {
        self.header.machine
    }

    pub fn place(
        objects: &[Object<'_>],
        mut unwind: Option<&mut Unwind>,
        options: PlacementOptions<'_>,
        got_size: u64,
        plt_size: u64,
        mut pie: Option<&mut Pie<'_>>,
        startup: &mut Startup,
    ) -> Result<Self> {
        let live = options.live;
        let header = options.header;
        let page = header.machine.page_alignment();
        let fix_a53_843419 = options.fix_a53_843419;
        let bounds = options.bounds;
        let mut padding = padding::Padding::new(objects, options);
        let mut placements: Vec<_> = objects
            .iter()
            .map(|o| vec![None; o.sections.len()])
            .collect();
        let mut segments = Vec::new();
        let mut tls = Tls::plan(objects, live);
        if tls.is_some() && pie.is_none() {
            return Err("TLS requires PIE and a dynamic loader".into());
        }
        let mut got_offset = None;
        let mut plt_offset = None;
        let base = if pie.is_some() { 0 } else { STATIC_BASE };
        let mut relro_sections = Vec::new();
        let mut section_order: [[Vec<(usize, usize)>; 2]; 3] = Default::default();
        for (oid, object) in objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if !section.allocated() || live.is_some_and(|live| !live.contains(oid, sid)) {
                    continue;
                }
                if pie.is_some() && relro_input(section) {
                    relro_sections.push((oid, sid));
                } else if !section.thread_local()
                    && section.name != b".eh_frame"
                    && !startup.claims(section)
                {
                    let class = usize::from(segment_class(section));
                    section_order[class][usize::from(section.kind == NOBITS)].push((oid, sid));
                }
            }
        }
        if let Some(bounds) = bounds {
            bounds.group(&mut section_order, live)?;
        }
        let header_slots = 4
            + usize::from(unwind.is_some())
            + startup.notes.header_count()
            + usize::from(tls.is_some())
            + pie.as_deref().map_or(0, Pie::extra_headers);
        let mut end = (EHDR + PHDR * header_slots) as u64;
        for (class, (flags, order)) in [5, 4, 6].into_iter().zip(section_order).enumerate() {
            let offset = if class == 0 { 0 } else { align(end, page)? };
            let mut cursor = if class == 0 { end } else { offset };
            let mut file_end = cursor;
            let mut any = false;
            if let Some(pie) = pie.as_deref_mut().filter(|_| class == 2) {
                cursor = pie.begin_relro(cursor);
                if got_size != 0 {
                    cursor = align(cursor, 8)?;
                    got_offset = Some(index(cursor)?);
                    cursor = cursor
                        .checked_add(got_size)
                        .ok_or("ELF image size overflow")?;
                }
                if let Some(tls) = &mut tls {
                    cursor = tls.place(cursor, base, objects, &mut placements)?;
                }
                for (oid, sid) in std::mem::take(&mut relro_sections) {
                    cursor = place_section(
                        cursor,
                        base,
                        &objects[oid].sections[sid],
                        &mut placements[oid][sid],
                    )?;
                }
                cursor = startup.place(
                    Location::Relro,
                    cursor,
                    base,
                    objects,
                    &mut placements,
                    false,
                )?;
                cursor = align(cursor, page)?;
                pie.finish_relro(cursor);
                file_end = cursor;
                any = true;
            }
            if class == 2 {
                let before = cursor;
                cursor = startup.place(
                    Location::Writable,
                    cursor,
                    base,
                    objects,
                    &mut placements,
                    false,
                )?;
                if cursor != before {
                    file_end = cursor;
                    any = true;
                }
            }
            for (backed, entries) in [true, false].into_iter().zip(order) {
                for (oid, sid) in entries {
                    any = true;
                    let section = &objects[oid].sections[sid];
                    if fix_a53_843419 && section.flags & EXEC != 0 {
                        cursor = a53_code_start(cursor, section)?;
                    }
                    cursor = padding.place(
                        (oid, sid),
                        section,
                        &mut placements[oid][sid],
                        base,
                        cursor,
                        backed && class < 2,
                    )?;
                    if backed {
                        file_end = cursor;
                    }
                }
            }
            padding.finish_segment();
            if class == 0 {
                cursor = startup.place(
                    Location::Code,
                    cursor,
                    base,
                    objects,
                    &mut placements,
                    fix_a53_843419,
                )?;
                file_end = cursor;
            }
            if class == 0 && plt_size != 0 {
                cursor = align(cursor, 16)?;
                plt_offset = Some(index(cursor)?);
                cursor = cursor
                    .checked_add(plt_size)
                    .ok_or("ELF image size overflow")?;
                file_end = cursor;
            }
            if let Some(unwind) = unwind.as_deref_mut().filter(|_| class == 1) {
                cursor = unwind.place(cursor, base, &mut placements)?;
                file_end = cursor;
                any = true;
            }
            if class == 1 && startup.notes.header_count() != 0 {
                cursor = startup
                    .notes
                    .place(cursor, base, objects, &mut placements)?;
                file_end = cursor;
                any = true;
            }
            if let Some(pie) = pie.as_deref_mut().filter(|_| class == 1) {
                cursor = pie.place_readonly(cursor)?;
                file_end = cursor;
                any = true;
            } else if class == 1 && got_size != 0 {
                cursor = align(cursor, 8)?;
                got_offset = Some(index(cursor)?);
                cursor = cursor
                    .checked_add(got_size)
                    .ok_or("ELF image size overflow")?;
                file_end = cursor;
                any = true;
            }
            if any || class == 0 {
                segments.push(Segment {
                    flags,
                    offset,
                    file_size: file_end - offset,
                    mem_size: cursor - offset,
                });
                end = file_end;
            }
        }
        let rust_metadata = if pie.as_deref().is_some_and(Pie::is_shared) {
            RustMetadata::place(objects, &mut placements, &mut end)?
        } else {
            None
        };
        if end > MAX_FILE_SIZE {
            return Err("ELF output exceeds 512 MiB".into());
        }
        let mut bytes = vec![0; index(end)?];
        for (o, places) in objects.iter().zip(&placements) {
            for (s, place) in o.sections.iter().zip(places) {
                if let Some((offset, size)) = place.and_then(|p| p.offset.map(|o| (o, p.size))) {
                    let size = index(size)?;
                    let dest = range(offset, size, bytes.len())?;
                    bytes[dest].copy_from_slice(&s.data[..size]);
                }
            }
        }
        startup.write_code_padding(&mut bytes, header)?;
        padding
            .sections
            .sort_unstable_by_key(|slot| (slot.object, slot.section));
        Ok(Self {
            sections: placements,
            padded_sections: padding.sections,
            reflow: padding.reflow,
            segments,
            header,
            fix_a53_843419,
            base,
            got_offset,
            got_size,
            plt_offset,
            plt_size,
            tls,
            rust_metadata,
            bytes,
        })
    }

    pub fn finish(
        mut self,
        entry: u64,
        unwind: Option<&Unwind>,
        pie: Option<&mut Pie<'_>>,
        startup: &Startup,
    ) -> Result<Vec<u8>> {
        let is_pie = pie.is_some();
        let prefix = pie.as_deref().map_or(0, Pie::prefix_headers);
        let stack = prefix + self.segments.len();
        let suffix = stack + 1 + usize::from(unwind.is_some());
        let first_note = suffix + pie.as_deref().map_or(0, |pie| pie.extra_headers() - prefix);
        let tls_index = first_note + startup.notes.header_count();
        let segment_count = tls_index + usize::from(self.tls.is_some());
        let b = &mut self.bytes;
        b[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
        let kind = if is_pie { 3u16 } else { 2u16 }; // ET_DYN / ET_EXEC
        put(b, 16, kind.to_le_bytes());
        put(b, 18, (self.header.machine as u16).to_le_bytes());
        put(b, 20, 1u32.to_le_bytes());
        put(b, 24, entry.to_le_bytes());
        put(b, 32, (EHDR as u64).to_le_bytes());
        put(b, 48, self.header.flags.to_le_bytes());
        put(b, 52, (EHDR as u16).to_le_bytes());
        put(b, 54, (PHDR as u16).to_le_bytes());
        put(b, 56, (segment_count as u16).to_le_bytes());
        for (i, s) in self.segments.iter().enumerate() {
            let h = EHDR + (prefix + i) * PHDR;
            put(b, h, 1u32.to_le_bytes()); // PT_LOAD
            put(b, h + 4, s.flags.to_le_bytes());
            put(b, h + 8, s.offset.to_le_bytes());
            put(b, h + 16, (self.base + s.offset).to_le_bytes());
            put(b, h + 24, (self.base + s.offset).to_le_bytes());
            put(b, h + 32, s.file_size.to_le_bytes());
            put(b, h + 40, s.mem_size.to_le_bytes());
            put(
                b,
                h + 48,
                self.header.machine.page_alignment().to_le_bytes(),
            );
        }
        let h = EHDR + stack * PHDR;
        put(b, h, STACK.to_le_bytes());
        put(b, h + 4, 6u32.to_le_bytes()); // Read/write, no execute.
        put(b, h + 48, 16u64.to_le_bytes());
        if is_pie || unwind.is_some() || startup.notes.header_count() != 0 {
            let mut headers = SectionHeaders::new(self.base);
            if let Some(unwind) = unwind {
                unwind.write(
                    b,
                    EHDR + (stack + 1) * PHDR,
                    self.segments[0].file_size,
                    self.base,
                    &mut headers,
                )?;
            }
            startup.notes.write(b, first_note, self.base, &mut headers);
            startup.add_sections(&mut headers);
            if let Some(tls) = &self.tls {
                tls.write(b, tls_index, self.base, &mut headers);
            }
            if let Some(metadata) = &self.rust_metadata {
                metadata.add_section(&mut headers);
            }
            if let Some(pie) = pie {
                pie.write(b, segment_count, suffix)?;
                pie.add_sections(
                    &mut headers,
                    self.got_offset,
                    self.got_size,
                    self.plt_offset,
                    self.plt_size,
                );
            }
            headers.write(b);
        }
        if self.fix_a53_843419 {
            self.verify_a53_layout()?;
        }
        Ok(self.bytes)
    }
}

fn relro_input(section: &Section<'_>) -> bool {
    section.allocated()
        && !section.thread_local()
        && section.flags & WRITE != 0
        && section.kind != NOBITS
        && (section.name == b".data.rel.ro" || section.name.starts_with(b".data.rel.ro."))
}

fn segment_class(section: &Section<'_>) -> u8 {
    if section.flags & EXEC != 0 {
        0
    } else if section.flags & WRITE != 0 {
        2
    } else {
        1
    }
}

pub fn align(value: u64, to: u64) -> Result<u64> {
    value
        .checked_add(to - 1)
        .map(|n| n & !(to - 1))
        .ok_or_else(|| "ELF alignment overflow".into())
}

pub fn put<const N: usize>(out: &mut [u8], at: usize, bytes: [u8; N]) {
    out[at..at + N].copy_from_slice(&bytes);
}

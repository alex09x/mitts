/*
 * Mitts Link — CRT entry fragments and initialization arrays
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub mod notes;

use std::ops::Range;

use crate::bytes::{index, Result};
use crate::gc::SectionGraph;
use crate::image::{align, place_section, Image, Placement, SectionHeaders};
use crate::input::SymbolRequirements;
use crate::link::LinkTarget;
use crate::object::{
    Object, Section, EXEC, FINI_ARRAY, INIT_ARRAY, PREINIT_ARRAY, PROGBITS, WRITE,
};
use notes::Notes;

const INIT: usize = 0;
const FINI: usize = 1;
const PREINIT: usize = 2;
const CTORS: usize = 3;
const DTORS: usize = 4;
const CLONES: usize = 5;
const GROUP_NAMES: [&[u8]; 6] = [
    b".init",
    b".fini",
    b".preinit_array",
    b".init_array",
    b".fini_array",
    b".tm_clone_table",
];

#[derive(Default)]
struct Group {
    entries: Vec<Entry>,
    span: Option<Range<u64>>,
    nonempty: bool,
    alignment: u64,
}

struct Entry {
    object: usize,
    section: usize,
    priority: u32,
}

pub struct Startup {
    pub notes: Notes,
    groups: [Group; 6],
    functions: [Option<(usize, usize)>; 2],
    enabled: bool,
    padding: Vec<Range<usize>>,
}

impl Startup {
    pub fn plan(
        objects: &[Object<'_>],
        requirements: &SymbolRequirements<'_>,
        enabled: bool,
    ) -> Result<Self> {
        let mut startup = Self {
            notes: Notes::collect(objects)?,
            groups: Default::default(),
            functions: [None; 2],
            enabled,
            padding: Vec::new(),
        };
        for (object, input) in objects.iter().enumerate() {
            for (section, s) in input
                .sections
                .iter()
                .enumerate()
                .filter(|(_, s)| s.allocated())
            {
                let Some(id) = group_for(s) else { continue };
                if !enabled {
                    if is_array(id) {
                        return Err(
                            "ELF initialization arrays require PIE and a dynamic loader".into()
                        );
                    }
                    continue;
                }
                let priority = match id {
                    PREINIT | CTORS | DTORS => array_priority(s.name, GROUP_NAMES[id])?,
                    INIT | FINI if s.flags & EXEC == 0 || s.kind != PROGBITS => {
                        return Err("expected executable .init or .fini fragments".into());
                    }
                    CLONES if s.flags & WRITE == 0 || s.kind != PROGBITS => {
                        return Err("expected a writable .tm_clone_table fragment".into());
                    }
                    _ => u32::MAX,
                };
                startup.groups[id].entries.push(Entry {
                    object,
                    section,
                    priority,
                });
                startup.groups[id].nonempty |= s.size != 0;
            }
            if enabled
                && input.sections.iter().any(|section| {
                    section.allocated()
                        && [b".ctors".as_slice(), b".dtors"].iter().any(|prefix| {
                            section.name == *prefix
                                || section
                                    .name
                                    .strip_prefix(*prefix)
                                    .is_some_and(|suffix| suffix.starts_with(b"."))
                        })
                })
            {
                return Err(
                    "legacy .ctors and .dtors are unsupported; use ELF initialization arrays"
                        .into(),
                );
            }
        }
        for group in &mut startup.groups[PREINIT..=DTORS] {
            group.entries.sort_by_key(|entry| entry.priority);
        }
        if enabled {
            for (id, name) in [b"_init".as_slice(), b"_fini"].into_iter().enumerate() {
                if let Some((object, symbol)) = requirements.definition(name) {
                    let symbol_ref = &objects[object].symbols[symbol];
                    if !objects[object]
                        .sections
                        .get(symbol_ref.section as usize)
                        .is_some_and(|s| {
                            s.allocated() && s.flags & EXEC != 0 && symbol_ref.value < s.size
                        })
                    {
                        return Err(format!(
                            "{} must refer to executable startup code",
                            String::from_utf8_lossy(name)
                        ));
                    }
                    startup.functions[id] = Some((object, symbol));
                }
            }
        }
        Ok(startup)
    }

    pub fn claims(&self, section: &Section<'_>) -> bool {
        notes::claims(section) || (self.enabled && group_for(section).is_some())
    }

    pub fn function_symbols(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.functions.iter().copied().flatten()
    }

    pub fn add_roots(&self, graph: &mut SectionGraph, objects: &[Object<'_>]) {
        for &(object, section) in &self.notes.abi_inputs {
            graph.root(object, section);
        }
        for entry in self.groups.iter().flat_map(|group| &group.entries) {
            graph.root(entry.object, entry.section);
        }
        for (object, symbol) in self.function_symbols() {
            graph.root(object, objects[object].symbols[symbol].section as usize);
        }
    }

    pub fn place(
        &mut self,
        location: Location,
        mut cursor: u64,
        base: u64,
        objects: &[Object<'_>],
        placements: &mut [Vec<Option<Placement>>],
        fix_a53_843419: bool,
    ) -> Result<u64> {
        let ids: &[usize] = match location {
            Location::Code => &[INIT, FINI],
            Location::Relro => &[PREINIT, CTORS, DTORS],
            Location::Writable => &[CLONES],
        };
        for &id in ids {
            let group = &mut self.groups[id];
            let Some(alignment) = group
                .entries
                .iter()
                .map(|entry| objects[entry.object].sections[entry.section].align)
                .max()
            else {
                continue;
            };
            group.alignment = if is_array(id) {
                alignment.max(8)
            } else {
                alignment
            };
            cursor = align(cursor, group.alignment)?;
            let start = cursor;
            for entry in &group.entries {
                let input = &objects[entry.object].sections[entry.section];
                let offset = if fix_a53_843419 && input.flags & EXEC != 0 {
                    crate::image::a53_code_start(cursor, input)?
                } else {
                    align(cursor, input.align)?
                };
                if is_array(id) && offset != cursor {
                    return Err(
                        "initialization array alignment would insert a null function pointer"
                            .into(),
                    );
                }
                if matches!(id, INIT | FINI) && offset != cursor {
                    self.padding.push(index(cursor)?..index(offset)?);
                }
                cursor = place_section(
                    offset,
                    base,
                    input,
                    &mut placements[entry.object][entry.section],
                )?;
            }
            group.span = Some(start..cursor);
        }
        Ok(cursor)
    }

    pub fn write_code_padding(
        &self,
        bytes: &mut [u8],
        header: crate::elf::ElfHeader,
    ) -> Result<()> {
        use crate::elf::Machine;

        for padding in &self.padding {
            let bytes = &mut bytes[padding.clone()];
            let (instructions, rest) = bytes.as_chunks_mut::<4>();
            match header.machine {
                Machine::X86_64 => bytes.fill(0x90),
                Machine::AArch64 => {
                    if !rest.is_empty() {
                        return Err("AArch64 startup code is not word-aligned".into());
                    }
                    instructions.fill(0xd503_201fu32.to_le_bytes());
                }
                Machine::RiscV64 => {
                    instructions.fill(0x0000_0013u32.to_le_bytes());
                    match rest {
                        [] => {}
                        [first, second] if header.flags & 1 != 0 => {
                            *first = 1;
                            *second = 0;
                        }
                        _ => return Err("RISC-V startup code is not instruction-aligned".into()),
                    }
                }
            }
        }
        Ok(())
    }

    pub fn tag_count(&self) -> usize {
        self.functions.iter().flatten().count()
            + self.groups[PREINIT..=DTORS]
                .iter()
                .filter(|group| group.nonempty)
                .count()
                * 2
    }

    pub fn tags(&self, image: &Image, objects: &[Object<'_>]) -> Result<Vec<(u64, u64)>> {
        let mut tags = Vec::with_capacity(self.tag_count());
        for (index, function) in self.functions.iter().enumerate() {
            if let Some((object, symbol)) = *function {
                tags.push((
                    12 + index as u64,
                    LinkTarget::Defined(object, symbol).address(image, objects)?,
                ));
            }
        }
        for (id, address_tag, size_tag) in [(PREINIT, 32, 33), (CTORS, 25, 27), (DTORS, 26, 28)] {
            if let Some(span) = self.groups[id]
                .span
                .as_ref()
                .filter(|span| !span.is_empty())
            {
                tags.push((address_tag, image.base + span.start));
                tags.push((size_tag, span.end - span.start));
            }
        }
        Ok(tags)
    }

    pub fn add_sections(&self, headers: &mut SectionHeaders) {
        for (id, group) in self.groups.iter().enumerate() {
            if let Some(span) = &group.span {
                let (kind, flags) = match id {
                    INIT | FINI => (1, 6),
                    PREINIT => (PREINIT_ARRAY, 3),
                    CTORS => (INIT_ARRAY, 3),
                    DTORS => (FINI_ARRAY, 3),
                    _ => (1, 3),
                };
                let header = headers.add(
                    GROUP_NAMES[id],
                    kind,
                    flags,
                    span.start,
                    span.end - span.start,
                    group.alignment,
                );
                if is_array(id) {
                    crate::image::put(header, 56, 8u64.to_le_bytes());
                }
            }
        }
    }

    pub fn emitted_sections(&self) -> usize {
        self.notes.emitted_sections()
            + self
                .groups
                .iter()
                .filter(|group| group.span.is_some())
                .count()
    }

    pub fn section_index(&self, section: &Section<'_>, has_unwind: bool) -> Option<u16> {
        let first = 1 + usize::from(has_unwind) * 2;
        if section.name == notes::ABI_TAG {
            return self
                .notes
                .abi_header_offset()
                .map(|offset| (first + offset) as u16);
        }
        let id = group_for(section)?;
        self.groups[id].span.as_ref()?;
        let before = self.groups[..id]
            .iter()
            .filter(|group| group.span.is_some())
            .count();
        Some((first + self.notes.emitted_sections() + before) as u16)
    }
}

pub enum Location {
    Code,
    Relro,
    Writable,
}

fn group_for(section: &Section<'_>) -> Option<usize> {
    if !section.allocated() || section.thread_local() {
        return None;
    }
    match (section.kind, section.name) {
        (PREINIT_ARRAY, _) => Some(PREINIT),
        (INIT_ARRAY, _) => Some(CTORS),
        (FINI_ARRAY, _) => Some(DTORS),
        (_, b".init") => Some(INIT),
        (_, b".fini") => Some(FINI),
        (_, b".tm_clone_table") => Some(CLONES),
        _ => None,
    }
}

fn is_array(id: usize) -> bool {
    (PREINIT..=DTORS).contains(&id)
}

fn array_priority(name: &[u8], prefix: &[u8]) -> Result<u32> {
    if name == prefix {
        return Ok(u32::MAX);
    }
    name.strip_prefix(prefix)
        .and_then(|suffix| suffix.strip_prefix(b"."))
        .and_then(|suffix| std::str::from_utf8(suffix).ok())
        .and_then(|suffix| suffix.parse::<u16>().ok())
        .map(u32::from)
        .ok_or_else(|| {
            format!(
                "invalid initialization array section {}",
                String::from_utf8_lossy(name)
            )
        })
}

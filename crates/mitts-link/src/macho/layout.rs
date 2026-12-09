/*
 * Mitts Link — Layout of Apple Silicon Mach-O segments and sections
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod sections;

use std::collections::BTreeMap;
use std::ops::Range;

use crate::bytes::{range, Result};

use super::commands::{align, text_start, BASE, PAGE};
use super::live::LiveSections;
use super::object::{label, padded, THREAD_BSS, THREAD_DATA, THREAD_DESCRIPTORS, ZEROFILL};
use super::options::Options;
use super::resolve::{Inputs, Target};
use sections::{region, segment_offsets, synthetic};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Key {
    region: u8,
    order: u8,
    name: [u8; 16],
}

pub(super) struct Group {
    pub name: [u8; 16],
    pub address: u64,
    pub size: usize,
    pub align: u32,
    pub flags: u32,
    pub file_offset: Option<usize>,
    segment: usize,
}

pub(super) struct Segment {
    pub name: [u8; 16],
    pub address: u64,
    pub offset: usize,
    pub size: u64,
    pub file_size: usize,
    pub protection: u32,
    pub flags: u32,
    pub groups: Range<usize>,
}

#[derive(Clone, Copy)]
struct Piece {
    group: usize,
    offset: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Location {
    pub address: u64,
    pub file_offset: Option<usize>,
    pub section: u8,
    pub segment: u8,
    pub within_segment: usize,
    pub writable: bool,
}

pub(super) struct Layout {
    pub groups: Vec<Group>,
    pub segments: Vec<Segment>,
    pub file_end: usize,
    pub vm_end: u64,
    pub base: u64,
    pub text_start: usize,
    pieces: Vec<Vec<Option<Piece>>>,
    got: Option<usize>,
    stubs: Option<usize>,
    unwind: Option<usize>,
}

impl Layout {
    pub fn new(
        inputs: &Inputs,
        live: &LiveSections,
        got: usize,
        stubs: usize,
        unwind: usize,
        options: &Options,
    ) -> Result<Self> {
        let mut groups = BTreeMap::new();
        let mut mappings = Vec::new();
        for (oid, object) in inputs.objects.iter().enumerate() {
            let mut sections = Vec::new();
            for (sid, section) in object.sections.iter().enumerate() {
                if !live.contains(oid, sid) || section.compact_unwind() {
                    sections.push(None);
                    continue;
                }
                if !matches!(
                    section.kind(),
                    0 | 1
                        | 2
                        | 3
                        | 4
                        | 5
                        | 9
                        | 0x0b
                        | 0x0e
                        | THREAD_DATA
                        | THREAD_BSS
                        | THREAD_DESCRIPTORS
                ) {
                    return Err(format!(
                        "{}: unsupported Mach-O section type {:#x} ({})",
                        object.name,
                        section.kind(),
                        label(&section.name)
                    ));
                }
                let region = region(&section.segment).ok_or_else(|| {
                    format!(
                        "{}: unsupported Mach-O segment {} for {}",
                        object.name,
                        label(&section.segment),
                        label(&section.name)
                    )
                })?;
                let order = match section.kind() {
                    THREAD_DATA | THREAD_BSS | THREAD_DESCRIPTORS if region != 2 => {
                        return Err("Mach-O thread-local sections must be in __DATA".into());
                    }
                    THREAD_DATA => 1,
                    THREAD_BSS => 2,
                    ZEROFILL => 3,
                    _ => 0,
                };
                let key = Key {
                    region,
                    order,
                    name: section.name,
                };
                // These flags describe input relocation tables, which are
                // replaced by dyld's own metadata in the final executable.
                let flags = section.flags & !0x0000_0300;
                let group = groups.entry(key).or_insert_with(|| Group::new(key, flags));
                let alignment = if section.kind() == THREAD_DESCRIPTORS {
                    section.align.max(3)
                } else {
                    section.align
                };
                let offset = if section.name == padded(b"__eh_frame") {
                    group.append_frames(section.size, alignment, flags)?
                } else {
                    group.append(section.size, alignment, section.align_bias, flags)?
                };
                sections.push(Some((key, offset)));
            }
            mappings.push(sections);
        }
        let got_key = synthetic(&mut groups, 1, b"__mitts_got", got, 8, 3, 0)?;
        let stub_key = synthetic(&mut groups, 0, b"__mitts_stubs", stubs, 12, 2, 0x8000_0400)?;
        let unwind_key = synthetic(&mut groups, 0, b"__unwind_info", unwind, 1, 2, 0)?;
        let keys: BTreeMap<_, _> = groups
            .keys()
            .copied()
            .enumerate()
            .map(|(i, key)| (key, i))
            .collect();
        let pieces = mappings
            .into_iter()
            .map(|sections| {
                sections
                    .into_iter()
                    .map(|entry| {
                        entry.map(|(key, offset)| Piece {
                            group: keys[&key],
                            offset,
                        })
                    })
                    .collect()
            })
            .collect();

        let mut file_end = 0;
        let base = if options.dylib { 0 } else { BASE };
        let regions = groups
            .keys()
            .fold(1u8, |mask, key| mask | (1 << key.region));
        let text_start = text_start(
            regions.count_ones() as usize,
            groups.len(),
            &inputs.libraries,
            options,
        )?;
        let mut vm_end = base;
        let mut segments = Vec::new();
        let mut output = Vec::new();
        if groups
            .first_key_value()
            .is_none_or(|(key, _)| key.region != 0)
        {
            file_end = align(text_start, PAGE)?;
            segments.push(Segment {
                name: padded(b"__TEXT"),
                address: base,
                offset: 0,
                size: file_end as u64,
                file_size: file_end,
                protection: 5,
                flags: 0,
                groups: 0..0,
            });
            vm_end += file_end as u64;
        }
        for entries in groups
            .into_iter()
            .collect::<Vec<_>>()
            .chunk_by(|a, b| a.0.region == b.0.region)
        {
            let number = entries[0].0.region;
            (file_end, vm_end) = segment_offsets(entries, file_end, vm_end)?;
            let mut cursor = if number == 0 { text_start } else { 0 };
            let mut backed = cursor;
            let first = output.len();
            for (key, group) in entries {
                let zero = key.order >= 2;
                cursor = align(cursor, 1 << group.align)?;
                let group = Group {
                    address: vm_end
                        .checked_add(cursor as u64)
                        .ok_or("Mach-O address overflow")?,
                    file_offset: if zero { None } else { Some(file_end + cursor) },
                    segment: segments.len(),
                    flags: if zero {
                        group.flags & 0xff
                    } else {
                        group.flags
                    },
                    ..*group
                };
                cursor = cursor
                    .checked_add(group.size)
                    .ok_or("Mach-O layout overflow")?;
                if !zero {
                    backed = cursor;
                }
                output.push(group);
            }
            let file_size = align(backed, PAGE)?;
            let size = align(cursor, PAGE)? as u64;
            let name = match number {
                0 => padded(b"__TEXT"),
                1 => padded(b"__DATA_CONST"),
                _ => padded(b"__DATA"),
            };
            segments.push(Segment {
                name,
                address: vm_end,
                offset: file_end,
                size,
                file_size,
                protection: if number == 0 { 5 } else { 3 },
                flags: if number == 1 { 0x10 } else { 0 },
                groups: first..output.len(),
            });
            file_end = file_end
                .checked_add(file_size)
                .ok_or("Mach-O file size overflow")?;
            vm_end = vm_end.checked_add(size).ok_or("Mach-O address overflow")?;
        }
        if output.len() > u8::MAX as usize
            || file_end > 512 * 1024 * 1024
            || vm_end - base > i32::MAX as u64
        {
            return Err("Mach-O image exceeds supported section or size limits".into());
        }
        Ok(Self {
            groups: output,
            segments,
            file_end,
            vm_end,
            base,
            text_start,
            pieces,
            got: got_key.map(|key| keys[&key]),
            stubs: stub_key.map(|key| keys[&key]),
            unwind: unwind_key.map(|key| keys[&key]),
        })
    }

    pub fn contents(&self, inputs: &Inputs, live: &LiveSections) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(self.file_end)
            .map_err(|error| error.to_string())?;
        bytes.resize(self.file_end, 0);
        for (oid, object) in inputs.objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if !live.contains(oid, sid) || section.compact_unwind() || section.data.is_empty() {
                    continue;
                }
                let loc = self.section(oid, sid, 0)?;
                let offset = loc
                    .file_offset
                    .ok_or("Mach-O section contents have no file address")?;
                let range = range(offset, section.data.len(), bytes.len())?;
                bytes[range].copy_from_slice(&section.data);
            }
        }
        Ok(bytes)
    }

    pub fn section(&self, object: usize, section: usize, offset: usize) -> Result<Location> {
        let piece = self
            .pieces
            .get(object)
            .and_then(|sections| sections.get(section))
            .and_then(|piece| *piece)
            .ok_or("reference to an absent Mach-O section")?;
        self.location(
            piece.group,
            piece
                .offset
                .checked_add(offset)
                .ok_or("Mach-O location overflow")?,
        )
    }

    fn location(&self, index: usize, offset: usize) -> Result<Location> {
        let group = &self.groups[index];
        if offset > group.size {
            return Err("address outside Mach-O section".into());
        }
        let address = group.address + offset as u64;
        Ok(Location {
            address,
            file_offset: group.file_offset.map(|base| base + offset),
            section: (index + 1) as u8,
            segment: (group.segment + usize::from(self.base != 0)) as u8,
            within_segment: (address - self.segments[group.segment].address) as usize,
            writable: self.segments[group.segment].protection & 2 != 0,
        })
    }

    pub fn got(&self, slot: usize) -> Result<Location> {
        self.location(self.got.ok_or("missing Mach-O GOT")?, slot * 8)
    }

    pub fn unwind_offset(&self) -> Result<usize> {
        self.location(self.unwind.ok_or("missing Mach-O unwind section")?, 0)?
            .file_offset
            .ok_or_else(|| "missing Mach-O unwind file offset".into())
    }

    pub fn stub(&self, slot: usize) -> Result<Location> {
        self.stub_word(slot, 0)
    }

    pub fn stub_word(&self, slot: usize, offset: usize) -> Result<Location> {
        self.location(
            self.stubs.ok_or("missing Mach-O stubs")?,
            slot * 12 + offset,
        )
    }

    pub fn thread_offset(&self, target: Target<'_>) -> Result<u64> {
        let Target::Section {
            object,
            section,
            offset,
            ..
        } = target
        else {
            return Err("Mach-O TLV descriptor requires a local template address".into());
        };
        let location = self.section(object, section, offset as usize)?;
        let group = &self.groups[usize::from(location.section) - 1];
        if !matches!(group.flags as u8, THREAD_DATA | THREAD_BSS) {
            return Err("Mach-O TLV descriptor references a non-template section".into());
        }
        let first = self
            .groups
            .iter()
            .find(|group| matches!(group.flags as u8, THREAD_DATA | THREAD_BSS))
            .ok_or("missing Mach-O TLV template")?;
        location
            .address
            .checked_sub(first.address)
            .ok_or_else(|| "Mach-O TLV offset underflow".into())
    }
}

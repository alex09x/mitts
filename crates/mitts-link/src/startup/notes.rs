/*
 * Mitts Link — x86 GNU properties and Linux ABI notes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use crate::bytes::{index, range, u32_at, Result};
use crate::elf::Machine;
use crate::image::{align, put, Placement, SectionHeaders, EHDR, PHDR};
use crate::object::{Object, Section};

pub const PROPERTY: &[u8] = b".note.gnu.property";
pub const ABI_TAG: &[u8] = b".note.ABI-tag";
const FEATURE_1_AND: u32 = 0xc000_0002;
const AARCH64_FEATURE_1_AND: u32 = 0xc000_0000;
const ISA_1_NEEDED: u32 = 0xc000_8002;
const FEATURE_2_USED: u32 = 0xc001_0001;
const ISA_1_USED: u32 = 0xc001_0002;
const PT_NOTE: u32 = 4;
const PT_GNU_PROPERTY: u32 = 0x6474_e553;

#[derive(Default)]
pub struct Notes {
    pub abi_inputs: Vec<(usize, usize)>,
    features: u32,
    isa: u32,
    properties: Vec<u8>,
    property_at: u64,
    abi: Range<u64>,
}

#[derive(Default)]
struct Properties {
    and: Option<u32>,
    needed: Option<u32>,
    feature_used: Option<u32>,
    isa_used: Option<u32>,
}

impl Notes {
    pub fn collect(objects: &[Object<'_>]) -> Result<Self> {
        let machine = objects
            .first()
            .map_or(Machine::default(), |object| object.header.machine);
        let feature_type = if machine == Machine::AArch64 {
            AARCH64_FEATURE_1_AND
        } else {
            FEATURE_1_AND
        };
        let mut result = Self {
            features: u32::MAX,
            ..Self::default()
        };
        let mut used = [Some(0), Some(0)];
        for (oid, object) in objects.iter().enumerate() {
            let mut properties_seen = None;
            for (sid, section) in object.sections.iter().enumerate() {
                if !section.allocated() {
                    continue;
                }
                match section.name {
                    PROPERTY => {
                        if properties_seen.is_some() {
                            return Err("object has multiple .note.gnu.property sections".into());
                        }
                        properties_seen = Some(properties(section.data, machine)?);
                    }
                    ABI_TAG => {
                        let (records, tail) = section.data.as_chunks::<32>();
                        if records.is_empty() || !tail.is_empty() {
                            return Err("invalid .note.ABI-tag records".into());
                        }
                        for record in records {
                            gnu_descriptor(record, 1)?;
                        }
                        result.abi_inputs.push((oid, sid));
                    }
                    _ => {}
                }
            }
            // Missing FEATURE_1_AND means the input did not request any
            // intersection feature, even when the input only defines data.
            let properties = properties_seen.unwrap_or_default();
            result.features &= properties.and.unwrap_or(0);
            result.isa |= properties.needed.unwrap_or(0);
            for (merged, supplied) in used
                .iter_mut()
                .zip([properties.feature_used, properties.isa_used])
            {
                *merged = merged.zip(supplied).map(|(before, value)| before | value);
            }
        }
        let merged = [
            (
                feature_type,
                (result.features != 0).then_some(result.features),
            ),
            (ISA_1_NEEDED, (result.isa != 0).then_some(result.isa)),
            (FEATURE_2_USED, used[0]),
            (ISA_1_USED, used[1]),
        ];
        if merged.iter().any(|(_, bits)| bits.is_some()) {
            result.properties = vec![0; 16];
            put(&mut result.properties, 0, 4u32.to_le_bytes());
            put(&mut result.properties, 8, 5u32.to_le_bytes());
            put(&mut result.properties, 12, *b"GNU\0");
            for (kind, value) in merged {
                if let Some(value) = value {
                    result.properties.extend(kind.to_le_bytes());
                    result.properties.extend(4u32.to_le_bytes());
                    result.properties.extend(value.to_le_bytes());
                    result.properties.extend(0u32.to_le_bytes());
                }
            }
            let size = (result.properties.len() - 16) as u32;
            put(&mut result.properties, 4, size.to_le_bytes());
        }
        Ok(result)
    }

    pub fn ibt(&self) -> bool {
        self.features & 1 != 0
    }

    pub fn header_count(&self) -> usize {
        usize::from(!self.abi_inputs.is_empty()) + usize::from(!self.properties.is_empty()) * 2
    }

    pub fn emitted_sections(&self) -> usize {
        usize::from(!self.abi_inputs.is_empty()) + usize::from(!self.properties.is_empty())
    }

    pub fn abi_header_offset(&self) -> Option<usize> {
        (!self.abi_inputs.is_empty()).then_some(usize::from(!self.properties.is_empty()))
    }

    pub fn place(
        &mut self,
        mut cursor: u64,
        base: u64,
        objects: &[Object<'_>],
        placements: &mut [Vec<Option<Placement>>],
    ) -> Result<u64> {
        if !self.properties.is_empty() {
            cursor = align(cursor, 8)?;
            self.property_at = cursor;
            cursor += self.properties.len() as u64;
        }
        if !self.abi_inputs.is_empty() {
            cursor = align(cursor, 4)?;
            self.abi.start = cursor;
            for &(object, section) in &self.abi_inputs {
                let size = objects[object].sections[section].size;
                placements[object][section] = Some(Placement {
                    address: base + cursor,
                    offset: Some(index(cursor)?),
                    size,
                });
                cursor += size;
            }
            self.abi.end = cursor;
        }
        Ok(cursor)
    }

    pub fn write(
        &self,
        bytes: &mut [u8],
        mut index: usize,
        base: u64,
        sections: &mut SectionHeaders,
    ) {
        if !self.properties.is_empty() {
            let offset = self.property_at;
            let size = self.properties.len() as u64;
            bytes[offset as usize..(offset + size) as usize].copy_from_slice(&self.properties);
            let notes = NoteRange {
                offset,
                size,
                align: 8,
            };
            notes.header(bytes, index, base, PT_NOTE);
            notes.header(bytes, index + 1, base, PT_GNU_PROPERTY);
            index += 2;
            sections.add(PROPERTY, 7, 2, offset, size, 8);
        }
        if !self.abi_inputs.is_empty() {
            let notes = NoteRange {
                offset: self.abi.start,
                size: self.abi.end - self.abi.start,
                align: 4,
            };
            notes.header(bytes, index, base, PT_NOTE);
            sections.add(ABI_TAG, 7, 2, notes.offset, notes.size, 4);
        }
    }
}

pub fn claims(section: &Section<'_>) -> bool {
    section.allocated() && matches!(section.name, PROPERTY | ABI_TAG)
}

fn gnu_descriptor(bytes: &[u8], kind: u32) -> Result<&[u8]> {
    let size = u32_at(bytes, 4)? as usize;
    if u32_at(bytes, 0)? != 4
        || u32_at(bytes, 8)? != kind
        || bytes.get(12..16) != Some(b"GNU\0")
        || size.checked_add(16) != Some(bytes.len())
    {
        return Err("invalid GNU ELF note".into());
    }
    Ok(&bytes[16..])
}

fn properties(bytes: &[u8], machine: Machine) -> Result<Properties> {
    let desc = gnu_descriptor(bytes, 5)?;
    let mut properties = Properties::default();
    let mut cursor = 0;
    while cursor < desc.len() {
        let entry = &desc[range(cursor, 16, desc.len())?];
        let kind = u32_at(entry, 0)?;
        if u32_at(entry, 4)? != 4 {
            return Err(format!("unsupported GNU property size for {kind:#x}"));
        }
        let value = u32_at(entry, 8)?;
        let slot = match (machine, kind) {
            (Machine::X86_64, FEATURE_1_AND) => &mut properties.and,
            (Machine::X86_64, ISA_1_NEEDED) => &mut properties.needed,
            (Machine::X86_64, FEATURE_2_USED) => &mut properties.feature_used,
            (Machine::X86_64, ISA_1_USED) => &mut properties.isa_used,
            (Machine::AArch64, AARCH64_FEATURE_1_AND) if value & !3 == 0 => &mut properties.and,
            _ => return Err(format!("unsupported GNU property {kind:#x}")),
        };
        if slot.replace(value).is_some() {
            return Err(format!("duplicate GNU property {kind:#x}"));
        }
        cursor += 16;
    }
    Ok(properties)
}

struct NoteRange {
    offset: u64,
    size: u64,
    align: u64,
}

impl NoteRange {
    fn header(&self, bytes: &mut [u8], index: usize, base: u64, kind: u32) {
        let at = EHDR + index * PHDR;
        put(bytes, at, kind.to_le_bytes());
        put(bytes, at + 4, 4u32.to_le_bytes());
        put(bytes, at + 8, self.offset.to_le_bytes());
        put(bytes, at + 16, (base + self.offset).to_le_bytes());
        put(bytes, at + 24, (base + self.offset).to_le_bytes());
        put(bytes, at + 32, self.size.to_le_bytes());
        put(bytes, at + 40, self.size.to_le_bytes());
        put(bytes, at + 48, self.align.to_le_bytes());
    }
}

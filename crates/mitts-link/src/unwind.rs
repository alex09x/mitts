/*
 * Mitts Link — ELF unwind frame layout and search table
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod gc;
mod records;
mod reuse;

use crate::bytes::{index, read, u32_at, Result};
use crate::image::{align, put, Placement, SectionHeaders};
use crate::object::Object;
use records::FrameRecords;
use reuse::FrameAnchors;
pub(crate) use reuse::FrameCode;

const PC_REL_I32: u8 = 0x1b;

struct FrameInput {
    object: usize,
    section: usize,
    align: u64,
    size: usize,
    offset: usize,
    padding: usize,
    records: FrameRecords,
    first_gc_node: usize,
    live_records: Option<Vec<bool>>,
}

#[derive(Clone, Copy)]
pub struct FrameRelocations<'a>(&'a FrameInput);

impl FrameRelocations<'_> {
    pub fn keeps(self, offset: u64) -> bool {
        let Ok(offset) = index(offset) else {
            return false;
        };
        let input = self.0;
        input
            .records
            .record_at(offset)
            .is_some_and(|id| input.keeps_record(id))
    }
}

pub struct Unwind {
    inputs: Vec<FrameInput>,
    anchors: FrameAnchors,
    frame_offset: usize,
    frame_align: u64,
    header_offset: usize,
    header_size: usize,
}

impl Unwind {
    pub fn collect(
        objects: &[Object<'_>],
        record_standalone: Option<&[Option<usize>]>,
    ) -> Result<Option<Self>> {
        let mut inputs = Vec::new();
        let mut anchors = FrameAnchors::default();
        for (object, input) in objects.iter().enumerate() {
            let first = inputs.len();
            let record = record_standalone.is_some_and(|files| files[object].is_some());
            for (section, s) in input.sections.iter().enumerate() {
                if s.name == b".eh_frame" && s.allocated() {
                    let records = FrameRecords::parse(s.data).map_err(|error| {
                        format!(".eh_frame in input object #{}: {error}", object + 1)
                    })?;
                    if record {
                        let _ = anchors.record_input(object, section, records.entries.len());
                    }
                    inputs.push(FrameInput {
                        object,
                        section,
                        align: s.align,
                        size: s.data.len(),
                        offset: 0,
                        padding: 0,
                        records,
                        first_gc_node: 0,
                        live_records: None,
                    });
                }
            }
            if first != inputs.len() {
                check_relocations(&mut inputs[first..], input, record.then_some(&mut anchors))?;
            }
        }
        Ok(inputs
            .iter()
            .map(|input| input.align)
            .max()
            .map(|frame_align| Self {
                inputs,
                anchors,
                frame_offset: 0,
                frame_align,
                header_offset: 0,
                header_size: 0,
            }))
    }

    pub fn place(
        &mut self,
        cursor: u64,
        base: u64,
        placements: &mut [Vec<Option<Placement>>],
    ) -> Result<u64> {
        let mut cursor = align(cursor, self.frame_align)?;
        self.frame_offset = index(cursor)?;
        let mut count = 0;
        let mut prior: Option<&mut FrameInput> = None;
        for input in self
            .inputs
            .iter_mut()
            .filter(|frame| frame.records.bytes_used != 0)
        {
            let aligned = align(cursor, input.align)?;
            if let Some(previous) = prior {
                // Padding between records would be a terminator. Append DW_CFA_nop
                // instructions to the preceding record instead.
                previous.padding += index(aligned - cursor)?;
            }
            input.offset = index(aligned)?;
            // Keep in-section addresses stable, including positions in any
            // zero-filled tail. The previous record absorbs those bytes as nops.
            input.padding = input.size - input.records.bytes_used;
            let size = input.size as u64;
            placements[input.object][input.section] = Some(Placement {
                address: base + aligned,
                offset: Some(input.offset),
                size,
            });
            cursor = aligned + size;
            count += input
                .records
                .entries
                .iter()
                .enumerate()
                .filter(|(id, record)| {
                    input.keeps_record(*id)
                        && record.fde.as_ref().is_some_and(records::Fde::has_range)
                })
                .count();
            prior = Some(input);
        }
        // Marker-only inputs share the final terminator, at their original offsets.
        let terminator = align(cursor, self.frame_align.max(4))?;
        if let Some(previous) = prior {
            previous.padding += index(terminator - cursor)?;
        }
        let terminator_offset = index(terminator)?;
        let mut terminator_size = 4;
        for input in &self.inputs {
            if input.records.bytes_used == 0 {
                terminator_size = terminator_size.max(input.size as u64);
                placements[input.object][input.section] = Some(Placement {
                    address: base + terminator,
                    offset: Some(terminator_offset),
                    size: input.size as u64,
                });
            }
        }
        let header = align(terminator + terminator_size, 4)?;
        self.header_offset = index(header)?;
        self.header_size = 12 + count * 8;
        Ok(header + self.header_size as u64)
    }

    pub fn write(
        &self,
        bytes: &mut [u8],
        phdr: usize,
        executable_end: u64,
        base: u64,
        headers: &mut SectionHeaders,
    ) -> Result<()> {
        let mut table = Vec::with_capacity((self.header_size - 12) / 8);
        for input in &self.inputs {
            if input.padding != 0 {
                let last = input
                    .records
                    .entries
                    .last()
                    .ok_or("missing final frame record")?;
                let offset = input.offset + last.start;
                let padding = u32::try_from(input.padding)
                    .map_err(|_| ".eh_frame record padding overflow")?;
                let size = u32_at(bytes, offset)?
                    .checked_add(padding)
                    .ok_or(".eh_frame record padding overflow")?;
                put(bytes, offset, size.to_le_bytes());
            }
            for (rid, record) in input.records.entries.iter().enumerate() {
                let Some(frame) = &record.fde else {
                    continue;
                };
                let fde = input.offset + record.start;
                let field = fde + 8;
                if !input.keeps_record(rid) {
                    // Preserve input offsets for references to populated .eh_frame
                    // sections, but leave a zero-range frame for discarded code.
                    let null_pc = i32::try_from(-(base as i64 + field as i64))
                        .map_err(|_| ".eh_frame dead FDE displacement overflows")?;
                    put(bytes, field, null_pc.to_le_bytes());
                    put(bytes, field + 4, 0u32.to_le_bytes());
                    continue;
                }
                let displacement = i32::from_le_bytes(read(bytes, field)?);
                let length = if frame.relocated_length {
                    i32::from_le_bytes(read(bytes, field + 4)?)
                } else {
                    frame.length
                };
                if length == 0 {
                    continue;
                }
                let pc = (field as i64) + i64::from(displacement);
                if length < 0 || pc < 0 || pc + i64::from(length) > executable_end as i64 {
                    return Err(".eh_frame FDE range is outside the executable segment".into());
                }
                table.push((self.relative(pc)?, self.relative(fde as i64)?));
            }
        }
        table.sort_unstable();
        let h = self.header_offset;
        // Version 1, PC-relative pointer, unsigned count, data-relative table.
        put(bytes, h, [1, PC_REL_I32, 0x03, 0x3b]);
        let eh_frame = self.relative(self.frame_offset as i64 - 4)?;
        put(bytes, h + 4, eh_frame.to_le_bytes());
        put(bytes, h + 8, (table.len() as u32).to_le_bytes());
        let header_size = 12 + table.len() * 8;
        for (i, (pc, fde)) in table.into_iter().enumerate() {
            put(bytes, h + 12 + 8 * i, pc.to_le_bytes());
            put(bytes, h + 16 + 8 * i, fde.to_le_bytes());
        }
        self.write_program_header(bytes, phdr, header_size as u64, base);
        headers.add(
            b".eh_frame",
            1,
            2,
            self.frame_offset as u64,
            (self.header_offset - self.frame_offset) as u64,
            self.frame_align,
        );
        headers.add(b".eh_frame_hdr", 1, 2, h as u64, header_size as u64, 4);
        Ok(())
    }

    fn relative(&self, offset: i64) -> Result<i32> {
        i32::try_from(offset - self.header_offset as i64)
            .map_err(|_| ".eh_frame_hdr displacement overflows".into())
    }

    fn write_program_header(&self, bytes: &mut [u8], at: usize, size: u64, base: u64) {
        let offset = self.header_offset as u64;
        put(bytes, at, 0x6474_e550u32.to_le_bytes()); // PT_GNU_EH_FRAME
        put(bytes, at + 4, 4u32.to_le_bytes());
        put(bytes, at + 8, offset.to_le_bytes());
        put(bytes, at + 16, (base + offset).to_le_bytes());
        put(bytes, at + 24, (base + offset).to_le_bytes());
        put(bytes, at + 32, size.to_le_bytes());
        put(bytes, at + 40, size.to_le_bytes());
        put(bytes, at + 48, 4u64.to_le_bytes());
    }
}

impl FrameInput {
    fn keeps_record(&self, record: usize) -> bool {
        self.live_records.as_ref().is_none_or(|live| live[record])
    }
}

fn check_relocations(
    inputs: &mut [FrameInput],
    object: &Object<'_>,
    mut recording: Option<&mut FrameAnchors>,
) -> Result<()> {
    for table in object.relocations.tables() {
        let Ok(input) = inputs.binary_search_by_key(&table.section, |input| input.section) else {
            continue;
        };
        let input = &mut inputs[input];
        let mut anchors = recording
            .as_deref_mut()
            .and_then(|recording| recording.get_mut(input.object, input.section));
        let machine = object.header.machine;
        for relocation in table
            .iter()
            .filter(|relocation| !machine.is_relocation_hint(relocation.kind))
        {
            let record = input.records.check_relocation(machine, &relocation)?;
            let entry = &input.records.entries[record];
            if let Some(anchors) = anchors.as_deref_mut() {
                anchors[record].observe(entry, object, &relocation);
            }
            if relocation.kind == machine.pc_relative_word()
                && entry.fde.is_some()
                && relocation.offset == (entry.start + 8) as u64
                && object.discards_symbol(&object.symbols[relocation.symbol])
            {
                input
                    .live_records
                    .get_or_insert_with(|| vec![true; input.records.entries.len()])[record] = false;
            }
        }
    }
    Ok(())
}

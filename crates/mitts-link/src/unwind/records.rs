/*
 * Mitts Link — ELF unwind record parsing
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::PC_REL_I32;
use crate::bytes::{index, range, read, u32_at, Result};
use crate::elf::Machine;
use crate::link::elf_relocation_width;
use crate::object::Relocation;

const PC_REL_I64: u8 = 0x1c;

#[derive(Default)]
pub struct FrameRecords {
    pub bytes_used: usize,
    pub entries: Vec<FrameRecord>,
}

pub struct FrameRecord {
    pub start: usize,
    pub fde: Option<Fde>,
    encoded_pointer: Option<(usize, usize)>,
    instructions: Range<usize>,
}

pub struct Fde {
    pub cie: usize,
    pub length: i32,
    pub relocated_length: bool,
}

impl Fde {
    pub fn has_range(&self) -> bool {
        self.length != 0 || self.relocated_length
    }
}

impl FrameRecord {
    pub(super) fn instructions(&self) -> Range<usize> {
        self.instructions.clone()
    }
}

struct Cie<'a> {
    personality: Option<(usize, usize)>,
    lsda_bytes: usize,
    instructions: &'a [u8],
}

impl FrameRecords {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut frames = Self::default();
        let mut cies = Vec::new();
        let mut offset = 0;
        while offset < data.len() {
            let length = u32_at(data, offset)?;
            if length == 0 && data[offset..].iter().all(|&byte| byte == 0) {
                break;
            }
            if !(4..0xffff_fff0).contains(&length) {
                return Err("unsupported DWARF frame record length".into());
            }
            let start = offset + 4;
            let record = range(start, length as usize, data.len())?;
            let body = &data[record.clone()];
            let cie = u32_at(body, 0)? as usize;
            let (fde, encoded_pointer, instructions) = if cie == 0 {
                let cie = parse_cie(&body[4..])?;
                cies.push((offset, frames.entries.len(), cie.lsda_bytes));
                (
                    None,
                    cie.personality
                        .map(|(offset, width)| (start + 4 + offset, width)),
                    cie.instructions,
                )
            } else {
                let cie_offset = start.checked_sub(cie).ok_or("invalid FDE CIE pointer")?;
                let cie_id = cies
                    .binary_search_by_key(&cie_offset, |(at, _, _)| *at)
                    .map_err(|_| "FDE does not refer to a preceding CIE")?;
                let (_, cie_record, lsda_bytes) = cies[cie_id];
                let (augmentation, instructions) =
                    augmentation_data(body.get(12..).ok_or("truncated FDE")?)?;
                if augmentation.len() != lsda_bytes {
                    return Err("unexpected FDE augmentation data".into());
                }
                let pointer = (lsda_bytes != 0)
                    .then(|| (record.end - instructions.len() - lsda_bytes, lsda_bytes));
                let length = i32::from_le_bytes(read(body, 8)?);
                if length < 0 {
                    return Err("negative FDE range".into());
                }
                (
                    Some(Fde {
                        cie: cie_record,
                        length,
                        relocated_length: false,
                    }),
                    pointer,
                    instructions,
                )
            };
            frames.entries.push(FrameRecord {
                start: offset,
                fde,
                encoded_pointer,
                instructions: record.end - instructions.len()..record.end,
            });
            offset = record.end;
        }
        frames.bytes_used = offset;
        Ok(frames)
    }

    pub fn check_relocation(&mut self, machine: Machine, relocation: &Relocation) -> Result<usize> {
        let offset = index(relocation.offset)?;
        let width = elf_relocation_width(machine, relocation.kind)?;
        if let Some(rid) = self.record_at(offset) {
            let record = &mut self.entries[rid];
            if let Some(fde) = record.fde.as_mut().filter(|_| offset == record.start + 12) {
                if machine.frame_range_adjustment(relocation.kind) {
                    fde.relocated_length = true;
                    return Ok(rid);
                }
            }
            let pc32_operand = (record.fde.is_some() && offset == record.start + 8)
                || record.encoded_pointer == Some((offset, 4));
            let pc64_operand = record.encoded_pointer == Some((offset, 8));
            if (pc32_operand && relocation.kind == machine.pc_relative_word())
                || (pc64_operand && machine.pc_relative_double_word() == Some(relocation.kind))
                || (offset >= record.instructions.start
                    && range(offset, width, record.instructions.end).is_ok())
            {
                return Ok(rid);
            }
        }
        Err("unsupported .eh_frame relocation over record metadata or padding".into())
    }

    pub fn record_at(&self, offset: usize) -> Option<usize> {
        let id = self
            .entries
            .partition_point(|record| record.start <= offset)
            .checked_sub(1)?;
        (offset < self.entries[id].instructions.end).then_some(id)
    }
}

fn parse_cie(data: &[u8]) -> Result<Cie<'_>> {
    let (&version, body) = data.split_first().ok_or("truncated CIE")?;
    let end = body
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("truncated CIE augmentation")?;
    if !matches!(version, 1 | 3) || body[..end].first() != Some(&b'z') {
        return Err("unsupported CIE version or augmentation".into());
    }
    let mut tail = &body[end + 1..];
    take_leb(&mut tail)?; // Code alignment.
    take_leb(&mut tail)?; // Data alignment (signed).
    if version == 1 {
        tail = tail.get(1..).ok_or("truncated CIE return register")?;
    } else {
        take_leb(&mut tail)?;
    }
    let (mut operands, instructions) = augmentation_data(tail)?;
    let mut personality = None;
    let mut lsda = None;
    let mut pc_encoding = false;
    let mut signal_frame = false;
    for &token in &body[1..end] {
        match token {
            b'P' if personality.is_none() => {
                let offset = data.len() - instructions.len() - operands.len() + 1;
                let encoding = advance(&mut operands, 1)?[0];
                let width = pointer_width(encoding & 0x7f)
                    .ok_or("unsupported CIE personality pointer encoding")?;
                advance(&mut operands, width)?;
                personality = Some((offset, width));
            }
            b'L' if lsda.is_none() => {
                let encoding = advance(&mut operands, 1)?[0];
                let width = if encoding == 0xff {
                    0 // DW_EH_PE_omit
                } else {
                    pointer_width(encoding).ok_or("unsupported CIE LSDA pointer encoding")?
                };
                lsda = Some(width);
            }
            b'R' if !pc_encoding => {
                if advance(&mut operands, 1)? != [PC_REL_I32] {
                    return Err(
                        "unsupported CIE FDE encoding (expected PC-relative signed 32-bit)".into(),
                    );
                }
                pc_encoding = true;
            }
            b'S' if !signal_frame => signal_frame = true,
            _ => return Err("unknown or repeated CIE augmentation".into()),
        }
    }
    if !pc_encoding || !operands.is_empty() {
        return Err("unexpected CIE augmentation data".into());
    }
    Ok(Cie {
        personality,
        lsda_bytes: lsda.unwrap_or(0),
        instructions,
    })
}

fn pointer_width(encoding: u8) -> Option<usize> {
    match encoding {
        PC_REL_I32 => Some(4),
        PC_REL_I64 => Some(8),
        _ => None,
    }
}

fn augmentation_data(mut tail: &[u8]) -> Result<(&[u8], &[u8])> {
    let length = take_leb(&mut tail)?;
    if length[1..].iter().any(|byte| byte & 0x7f != 0) {
        return Err("unsupported .eh_frame augmentation length".into());
    }
    let data = advance(&mut tail, usize::from(length[0] & 0x7f))?;
    Ok((data, tail))
}

fn advance<'a>(tail: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    let (data, rest) = tail
        .split_at_checked(size)
        .ok_or("truncated .eh_frame augmentation data")?;
    *tail = rest;
    Ok(data)
}

fn take_leb<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let end = data
        .iter()
        .take(10)
        .position(|byte| byte & 0x80 == 0)
        .ok_or("unterminated LEB128 in .eh_frame")?;
    let (encoded, tail) = data.split_at(end + 1);
    *data = tail;
    Ok(encoded)
}

/*
 * Mitts Build — RISC-V ELF relocation encoding
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub(super) mod alignment;
pub(super) mod arithmetic;

use std::collections::HashMap;

use crate::bytes::Result;
use crate::image::Image;
use crate::object::{Object, Relocation, Symbol, NOBITS, WRITE};

use super::{field, integer, signed};

const ABS32: u32 = 1;
const ABS64: u32 = 2;
const BRANCH: u32 = 16;
const JAL: u32 = 17;
const CALL: u32 = 18;
const CALL_PLT: u32 = 19;
pub(super) const GOT_HI20: u32 = 20;
pub(super) const TLS_GOT_HI20: u32 = 21;
pub(super) const TLS_GD_HI20: u32 = 22;
const PCREL_HI20: u32 = 23;
const PCREL_LO12_I: u32 = 24;
const PCREL_LO12_S: u32 = 25;
const HI20: u32 = 26;
const LO12_I: u32 = 27;
const LO12_S: u32 = 28;
const TPREL_HI20: u32 = 29;
const TPREL_LO12_I: u32 = 30;
const TPREL_LO12_S: u32 = 31;
pub(super) const TPREL_ADD: u32 = 32;
const ADD8: u32 = 33;
const ADD64: u32 = 36;
const SUB8: u32 = 37;
const SUB64: u32 = 40;
pub(super) const ALIGN: u32 = 43;
const RVC_BRANCH: u32 = 44;
const RVC_JUMP: u32 = 45;
const SUB6: u32 = 52;
const SET6: u32 = 53;
const SET8: u32 = 54;
const SET32: u32 = 56;
const PCREL32: u32 = 57;

#[derive(Default)]
pub(super) struct HighParts(HashMap<(usize, usize, u64), i128>);

impl HighParts {
    pub(super) fn insert(
        &mut self,
        object: usize,
        relocation: &Relocation,
        delta: i128,
    ) -> Result<()> {
        let key = (object, relocation.section, relocation.offset);
        if self.0.insert(key, delta).is_some() {
            return Err("multiple RISC-V high relocations at the same instruction".into());
        }
        Ok(())
    }

    pub(super) fn for_low(
        &self,
        object: usize,
        anchor: &Symbol<'_>,
        relocation: &Relocation,
    ) -> Result<i128> {
        // The low instruction names the high instruction's label. Its own PC
        // is not the origin of the pair, and the label is not the target.
        if anchor.section as usize != relocation.section || relocation.addend != 0 {
            return Err(
                "RISC-V PCREL_LO12 requires a label in the same section and zero addend".into(),
            );
        }
        self.0
            .get(&(object, relocation.section, anchor.value))
            .copied()
            .ok_or_else(|| "RISC-V PCREL_LO12 has no matching high relocation".into())
    }
}

pub(super) fn is_paired_high(kind: u32) -> bool {
    matches!(kind, GOT_HI20 | TLS_GOT_HI20 | TLS_GD_HI20 | PCREL_HI20)
}

pub(super) fn global_pointer(image: &Image, objects: &[Object<'_>]) -> Result<u64> {
    let writable = image
        .writable_start()
        .ok_or("RISC-V startup needs a writable segment")?;
    let mut data = None;
    let mut small_data = None;
    let mut bss_end = writable;
    for (sections, placements) in objects
        .iter()
        .map(|object| &object.sections)
        .zip(&image.sections)
    {
        for (section, placement) in sections.iter().zip(placements) {
            let Some(place) = *placement else { continue };
            if section.flags & WRITE == 0 {
                continue;
            }
            if section.name == b".data" || section.name.starts_with(b".data.") {
                data = Some(data.map_or(place.address, |old: u64| old.min(place.address)));
            }
            if matches!(section.name, b".sdata" | b".sbss")
                || section.name.starts_with(b".sdata.")
                || section.name.starts_with(b".sbss.")
            {
                small_data =
                    Some(small_data.map_or(place.address, |old: u64| old.min(place.address)));
            }
            if section.kind == NOBITS {
                bss_end = bss_end.max(place.address + place.size);
            }
        }
    }
    let data = data.unwrap_or(writable);
    let small_data = small_data.unwrap_or(data);
    Ok((small_data + 0x800).min((data + 0x800).max(bss_end.saturating_sub(0x800))))
}

pub(super) fn refers_to_global_pointer(kind: u32, symbol: &Symbol<'_>) -> bool {
    kind == PCREL_HI20
        && symbol.section == crate::object::UNDEF
        && symbol.name == b"__global_pointer$"
}

pub(super) fn is_paired_low(kind: u32) -> bool {
    matches!(kind, PCREL_LO12_I | PCREL_LO12_S)
}

pub(super) fn is_local_tls(kind: u32) -> bool {
    matches!(kind, TPREL_HI20 | TPREL_LO12_I | TPREL_LO12_S | TPREL_ADD)
}

pub(super) fn check_tprel_add(bytes: &[u8]) -> Result<()> {
    let instruction = crate::bytes::u32_at(bytes, 0)?;
    let tp = (instruction >> 15) & 0x1f == 4 || (instruction >> 20) & 0x1f == 4;
    if instruction & 0xfe00_707f != 0x33 || !tp {
        return Err("R_RISCV_TPREL_ADD requires ADD with the thread pointer".into());
    }
    Ok(())
}

pub(super) fn is_call(kind: u32) -> bool {
    matches!(kind, CALL | CALL_PLT | JAL)
}

pub(super) fn is_narrow_absolute(kind: u32) -> bool {
    matches!(kind, ABS32 | HI20 | LO12_I | LO12_S)
}

pub(super) fn is_direct_relative(kind: u32) -> bool {
    matches!(
        kind,
        BRANCH | RVC_BRANCH | RVC_JUMP | CALL | CALL_PLT | JAL | PCREL32 | PCREL_HI20
    )
}

pub(super) fn width(kind: u32) -> Result<usize> {
    match kind {
        ABS64 | CALL | CALL_PLT => Ok(8),
        ABS32 | BRANCH | JAL | GOT_HI20 | TLS_GOT_HI20 | TLS_GD_HI20 | PCREL_HI20
        | PCREL_LO12_I | PCREL_LO12_S | HI20 | LO12_I | LO12_S | PCREL32 | TPREL_HI20
        | TPREL_LO12_I | TPREL_LO12_S | TPREL_ADD => Ok(4),
        RVC_BRANCH | RVC_JUMP => Ok(2),
        ADD8..=ADD64 => Ok(1 << (kind - ADD8)),
        SUB8..=SUB64 => Ok(1 << (kind - SUB8)),
        SUB6 | SET6 => Ok(1),
        SET8..=SET32 => Ok(1 << (kind - SET8)),
        _ => Err("unsupported RISC-V relocation".into()),
    }
}

pub(super) fn apply(kind: u32, bytes: &mut [u8], target: i128, pc: i128) -> Result<()> {
    let delta = target - pc;
    match kind {
        ABS32 | ABS64 => integer(bytes, target, true),
        PCREL32 => integer(bytes, delta, false),
        CALL | CALL_PLT => {
            aligned(delta)?;
            high(&mut bytes[..4], delta)?;
            low_i(&mut bytes[4..], delta)
        }
        GOT_HI20 | TLS_GOT_HI20 | TLS_GD_HI20 | PCREL_HI20 => high(bytes, delta),
        HI20 | TPREL_HI20 => high(bytes, target),
        PCREL_LO12_I | LO12_I | TPREL_LO12_I => low_i(bytes, target),
        PCREL_LO12_S | LO12_S | TPREL_LO12_S => {
            let low = target as u32 & 0xfff;
            field(
                bytes,
                0xfe00_0f80,
                ((low & 0xfe0) << 20) | ((low & 0x1f) << 7),
            )
        }
        JAL => {
            let imm = branch_immediate(delta, 21)?;
            let value = ((imm & 0x10_0000) << 11)
                | ((imm & 0x7fe) << 20)
                | ((imm & 0x800) << 9)
                | (imm & 0xff000);
            field(bytes, 0xffff_f000, value)
        }
        BRANCH => {
            let imm = branch_immediate(delta, 13)?;
            let value = ((imm & 0x1000) << 19)
                | ((imm & 0x7e0) << 20)
                | ((imm & 0x1e) << 7)
                | ((imm & 0x800) >> 4);
            field(bytes, 0xfe00_0f80, value)
        }
        RVC_BRANCH => {
            let imm = branch_immediate(delta, 9)? as u16;
            let value = ((imm & 0x100) << 4)
                | ((imm & 0x18) << 7)
                | ((imm & 0xc0) >> 1)
                | ((imm & 0x06) << 2)
                | ((imm & 0x20) >> 3);
            compressed(bytes, 0x1c7c, value)
        }
        RVC_JUMP => {
            let imm = branch_immediate(delta, 12)? as u16;
            let value = ((imm & 0x800) << 1)
                | ((imm & 0x10) << 7)
                | ((imm & 0x300) << 1)
                | ((imm & 0x400) >> 2)
                | ((imm & 0x40) << 1)
                | ((imm & 0x80) >> 1)
                | ((imm & 0x0e) << 2)
                | ((imm & 0x20) >> 3);
            compressed(bytes, 0x1ffc, value)
        }
        SUB6 | SET6 => {
            let value = if kind == SUB6 {
                bytes[0].wrapping_sub(target as u8)
            } else {
                target as u8
            };
            bytes[0] = (bytes[0] & 0xc0) | (value & 0x3f);
            Ok(())
        }
        SET8..=SET32 => {
            bytes.copy_from_slice(&target.to_le_bytes()[..bytes.len()]);
            Ok(())
        }
        ADD8..=ADD64 | SUB8..=SUB64 => {
            let mut old = [0; 8];
            old[..bytes.len()].copy_from_slice(bytes);
            let old = u64::from_le_bytes(old);
            let value = if kind <= ADD64 {
                old.wrapping_add(target as u64)
            } else {
                old.wrapping_sub(target as u64)
            };
            bytes.copy_from_slice(&value.to_le_bytes()[..bytes.len()]);
            Ok(())
        }
        _ => Err("unsupported RISC-V relocation".into()),
    }
}

fn high(instruction: &mut [u8], value: i128) -> Result<()> {
    let rounded = signed((value + 0x800) >> 12, 20)?;
    field(instruction, 0xffff_f000, rounded << 12)
}

fn low_i(instruction: &mut [u8], value: i128) -> Result<()> {
    field(instruction, 0xfff0_0000, (value as u32 & 0xfff) << 20)
}

pub(super) fn indirect_jump(bytes: &mut [u8], slot: u64, pc: u64) -> Result<()> {
    // t3 is a caller-saved register. Eager GOT binding avoids a resolver PLT.
    for (word, instruction) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
        0x0000_0e17u32, // auipc t3, high
        0x000e_3e03,    // ld t3, low(t3)
        0x000e_0067,    // jr t3
        0x0000_0013,    // nop
    ]) {
        *word = instruction.to_le_bytes();
    }
    let delta = i128::from(slot) - i128::from(pc);
    high(&mut bytes[..4], delta)?;
    low_i(&mut bytes[4..8], delta)
}

fn aligned(value: i128) -> Result<()> {
    if value & 1 != 0 {
        return Err("RISC-V branch target is not instruction-aligned".into());
    }
    Ok(())
}

fn branch_immediate(delta: i128, bits: u32) -> Result<u32> {
    aligned(delta)?;
    signed(delta, bits)
}

fn compressed(bytes: &mut [u8], mask: u16, value: u16) -> Result<()> {
    let old = crate::bytes::u16_at(bytes, 0)?;
    bytes.copy_from_slice(&((old & !mask) | value).to_le_bytes());
    Ok(())
}

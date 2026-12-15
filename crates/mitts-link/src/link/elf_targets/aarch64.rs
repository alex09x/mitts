/*
 * Mitts Build — AArch64 ELF relocation encoding
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

use super::{field, integer, signed};

const ABS64: u32 = 257;
const ABS32: u32 = 258;
const ABS16: u32 = 259;
const PREL64: u32 = 260;
const PREL32: u32 = 261;
const PREL16: u32 = 262;
const LD_PREL_LO19: u32 = 273;
const ADR_PREL_LO21: u32 = 274;
const ADR_PREL_PG_HI21: u32 = 275;
const ADR_PREL_PG_HI21_NC: u32 = 276;
const ADD_ABS_LO12_NC: u32 = 277;
const LDST8_ABS_LO12_NC: u32 = 278;
const TSTBR14: u32 = 279;
const CONDBR19: u32 = 280;
const JUMP26: u32 = 282;
const CALL26: u32 = 283;
const LDST16_ABS_LO12_NC: u32 = 284;
const LDST32_ABS_LO12_NC: u32 = 285;
const LDST64_ABS_LO12_NC: u32 = 286;
const LDST128_ABS_LO12_NC: u32 = 299;
const ADR_GOT_PAGE: u32 = 311;
const LD64_GOT_LO12_NC: u32 = 312;
const TLSIE_ADR_GOTTPREL_PAGE21: u32 = 541;
const TLSIE_LD64_GOTTPREL_LO12_NC: u32 = 542;
const TLSLE_ADD_HI12: u32 = 549;
const TLSLE_ADD_LO12: u32 = 550;
const TLSLE_ADD_LO12_NC: u32 = 551;
const TLSLE_LDST8: u32 = 552;
const TLSLE_LDST64_NC: u32 = 559;
const TLSDESC_ADR_PAGE21: u32 = 562;
const TLSDESC_LD64_LO12: u32 = 563;
const TLSDESC_ADD_LO12: u32 = 564;
pub(super) const TLSDESC_CALL: u32 = 569;
const TLSLE_LDST128: u32 = 570;
const TLSLE_LDST128_NC: u32 = 571;

pub(super) fn uses_got(kind: u32) -> bool {
    matches!(kind, ADR_GOT_PAGE | LD64_GOT_LO12_NC)
}

pub(super) fn uses_initial_exec_tls(kind: u32) -> bool {
    matches!(
        kind,
        TLSIE_ADR_GOTTPREL_PAGE21 | TLSIE_LD64_GOTTPREL_LO12_NC
    )
}

pub(super) fn uses_tls_descriptor(kind: u32) -> bool {
    matches!(
        kind,
        TLSDESC_ADR_PAGE21 | TLSDESC_LD64_LO12 | TLSDESC_ADD_LO12
    )
}

pub(super) fn is_local_tls(kind: u32) -> bool {
    matches!(
        kind,
        TLSLE_ADD_HI12..=TLSLE_LDST64_NC | TLSLE_LDST128 | TLSLE_LDST128_NC
    )
}

pub(super) fn check_tls_call(bytes: &[u8]) -> Result<()> {
    if crate::bytes::u32_at(bytes, 0)? & 0xffff_fc1f != 0xd63f_0000 {
        return Err("R_AARCH64_TLSDESC_CALL requires BLR".into());
    }
    Ok(())
}

pub(super) fn is_call(kind: u32) -> bool {
    matches!(kind, CALL26 | JUMP26)
}

pub(super) fn is_narrow_absolute(kind: u32) -> bool {
    matches!(kind, ABS32 | ABS16)
}

pub(super) fn is_direct_relative(kind: u32) -> bool {
    matches!(
        kind,
        JUMP26
            | CALL26
            | CONDBR19
            | TSTBR14
            | LD_PREL_LO19
            | ADR_PREL_LO21
            | ADR_PREL_PG_HI21
            | ADR_PREL_PG_HI21_NC
            | PREL64
            | PREL32
            | PREL16
    )
}

pub(super) fn width(kind: u32) -> Result<usize> {
    match kind {
        ABS64 | PREL64 => Ok(8),
        ABS16 | PREL16 => Ok(2),
        ABS32
        | PREL32
        | LD_PREL_LO19
        | ADR_PREL_LO21
        | ADR_PREL_PG_HI21
        | ADR_PREL_PG_HI21_NC
        | ADD_ABS_LO12_NC
        | LDST8_ABS_LO12_NC
        | TSTBR14
        | CONDBR19
        | JUMP26
        | CALL26
        | LDST16_ABS_LO12_NC
        | LDST32_ABS_LO12_NC
        | LDST64_ABS_LO12_NC
        | LDST128_ABS_LO12_NC
        | ADR_GOT_PAGE
        | LD64_GOT_LO12_NC
        | TLSDESC_ADR_PAGE21
        | TLSDESC_LD64_LO12
        | TLSDESC_ADD_LO12
        | TLSDESC_CALL
        | TLSIE_ADR_GOTTPREL_PAGE21
        | TLSIE_LD64_GOTTPREL_LO12_NC => Ok(4),
        _ if is_local_tls(kind) => Ok(4),
        _ => Err("unsupported AArch64 relocation".into()),
    }
}

pub(super) fn apply(kind: u32, bytes: &mut [u8], target: i128, pc: i128) -> Result<()> {
    let delta = target - pc;
    match kind {
        ABS64 | ABS32 | ABS16 => integer(bytes, target, true),
        PREL64 | PREL32 | PREL16 => integer(bytes, delta, false),
        JUMP26 | CALL26 => branch(bytes, delta, 26, 0),
        CONDBR19 | LD_PREL_LO19 => branch(bytes, delta, 19, 5),
        TSTBR14 => branch(bytes, delta, 14, 5),
        ADR_PREL_LO21 => adr(bytes, signed(delta, 21)?),
        ADR_PREL_PG_HI21
        | ADR_PREL_PG_HI21_NC
        | ADR_GOT_PAGE
        | TLSDESC_ADR_PAGE21
        | TLSIE_ADR_GOTTPREL_PAGE21 => {
            // ADRP uses 4 KiB pages even when the Linux loader uses 64 KiB.
            let pages = (target >> 12) - (pc >> 12);
            let value = if kind == ADR_PREL_PG_HI21_NC {
                pages as u32 & 0x1f_ffff
            } else {
                signed(pages, 21)?
            };
            adr(bytes, value)
        }
        ADD_ABS_LO12_NC | LDST8_ABS_LO12_NC | TLSDESC_ADD_LO12 => page_offset(bytes, target, 0),
        LDST16_ABS_LO12_NC => page_offset(bytes, target, 1),
        LDST32_ABS_LO12_NC => page_offset(bytes, target, 2),
        LDST64_ABS_LO12_NC | LD64_GOT_LO12_NC | TLSDESC_LD64_LO12 | TLSIE_LD64_GOTTPREL_LO12_NC => {
            page_offset(bytes, target, 3)
        }
        LDST128_ABS_LO12_NC => page_offset(bytes, target, 4),
        _ if is_local_tls(kind) => local_tls(kind, bytes, target),
        _ => Err("unsupported AArch64 relocation".into()),
    }
}

fn adr(instruction: &mut [u8], imm: u32) -> Result<()> {
    field(
        instruction,
        0x60ff_ffe0,
        ((imm & 3) << 29) | ((imm >> 2) << 5),
    )
}

pub(super) fn indirect_jump(bytes: &mut [u8], slot: u64, pc: u64) -> Result<()> {
    // The AArch64 ABI reserves x16 and x17 as call-clobbered IP registers.
    for (word, instruction) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
        0x9000_0010u32, // adrp x16, GOT page
        0xf940_0211,    // ldr x17, [x16, GOT offset]
        0xd61f_0220,    // br x17
        0xd503_201f,    // nop
    ]) {
        *word = instruction.to_le_bytes();
    }
    let slot = i128::from(slot);
    let pc = i128::from(pc);
    apply(ADR_GOT_PAGE, &mut bytes[..4], slot, pc)?;
    apply(LD64_GOT_LO12_NC, &mut bytes[4..8], slot, pc + 4)
}

fn branch(instruction: &mut [u8], delta: i128, bits: u32, shift: u32) -> Result<()> {
    if delta & 3 != 0 {
        return Err("AArch64 branch or literal target is not word-aligned".into());
    }
    let imm = signed(delta >> 2, bits)?;
    field(instruction, ((1 << bits) - 1) << shift, imm << shift)
}

fn page_offset(instruction: &mut [u8], target: i128, shift: u32) -> Result<()> {
    if target & ((1 << shift) - 1) != 0 {
        return Err("AArch64 load/store target is not aligned for the access width".into());
    }
    field(
        instruction,
        0x003f_fc00,
        (((target as u32) & 0xfff) >> shift) << 10,
    )
}

fn local_tls(kind: u32, instruction: &mut [u8], offset: i128) -> Result<()> {
    if kind == TLSLE_ADD_HI12 {
        if !(0..(1 << 24)).contains(&offset) {
            return Err("AArch64 local-exec TLS offset exceeds 24 bits".into());
        }
        return field(instruction, 0x003f_fc00, ((offset as u32) >> 12) << 10);
    }
    let (shift, checked) = match kind {
        TLSLE_ADD_LO12 => (0, true),
        TLSLE_ADD_LO12_NC => (0, false),
        TLSLE_LDST8..=TLSLE_LDST64_NC => {
            let kind = kind - TLSLE_LDST8;
            (kind / 2, kind.is_multiple_of(2))
        }
        _ => (4, kind == TLSLE_LDST128),
    };
    if checked && !(0..4096).contains(&offset) {
        return Err("AArch64 TLS low relocation exceeds 12 bits".into());
    }
    page_offset(instruction, offset, shift)
}

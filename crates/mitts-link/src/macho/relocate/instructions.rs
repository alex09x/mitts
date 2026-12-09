/*
 * Mitts Link — ARM64 instruction relocation encoding
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn branch(word: u32, at: u64, target: u64) -> Result<u32> {
    if word & 0x7c00_0000 != 0x1400_0000 {
        return Err("ARM64 branch relocation is not on B or BL".into());
    }
    let original = i64::from(((word & 0x03ff_ffff) as i32) << 6 >> 4);
    let delta = i128::from(target) - i128::from(at) + i128::from(original);
    if delta & 3 != 0 || !(-(1 << 27)..(1 << 27)).contains(&delta) {
        return Err("ARM64 branch displacement is out of range".into());
    }
    Ok((word & 0xfc00_0000) | ((delta >> 2) as u32 & 0x03ff_ffff))
}

pub(super) fn adrp(word: u32, at: u64, target: u64) -> Result<u32> {
    if word & 0x9f00_0000 != 0x9000_0000 {
        return Err("ARM64 page relocation is not on ADRP".into());
    }
    let encoded = ((word >> 29) & 3) | (((word >> 5) & 0x7ffff) << 2);
    let original = i128::from((encoded as i32) << 11 >> 11);
    let delta = i128::from(target >> 12) - i128::from(at >> 12) + original;
    if !(-(1 << 20)..(1 << 20)).contains(&delta) {
        return Err("ARM64 page displacement is out of range".into());
    }
    let delta = delta as u32;
    Ok((word & !0x60ff_ffe0) | ((delta & 3) << 29) | (((delta >> 2) & 0x7ffff) << 5))
}

pub(super) fn pageoff(word: u32, target: u64) -> Result<u32> {
    let scale = if word & 0x3b00_0000 == 0x3900_0000 {
        if word & 0x0480_0000 == 0x0480_0000 {
            4
        } else {
            word >> 30
        }
    } else if word & 0x1f40_0000 == 0x1100_0000 {
        0
    } else {
        return Err("ARM64 page offset relocation is not on ADD or an immediate load/store".into());
    };
    let offset = target & 0xfff;
    let original = u64::from((word >> 10) & 0xfff) << scale;
    let offset = offset + original;
    if offset >= 4096 || offset & ((1 << scale) - 1) != 0 {
        return Err("ARM64 page offset is out of range or misaligned".into());
    }
    Ok((word & !0x003f_fc00) | (((offset >> scale) as u32) << 10))
}

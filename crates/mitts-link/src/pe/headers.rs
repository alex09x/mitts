/*
 * Mitts Build — PE32+ image headers
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::image::{FILE_ALIGN, IMAGE_BASE, VIRTUAL_ALIGN};
use crate::pe::placement::Placement;

pub(super) const OPTIONAL: usize = 0x98;

pub(super) fn initialize(
    bytes: &mut [u8],
    sections: usize,
    entry: u32,
    image_size: u32,
    header_size: u32,
    relocations: bool,
) {
    bytes[0..2].copy_from_slice(b"MZ");
    put(bytes, 0x3c, 0x80u32.to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    put(bytes, 0x84, 0x8664u16.to_le_bytes());
    put(bytes, 0x86, (sections as u16).to_le_bytes());
    put(bytes, 0x94, 240u16.to_le_bytes());
    put(
        bytes,
        0x96,
        (if relocations { 0x22u16 } else { 0x23u16 }).to_le_bytes(),
    );
    put(bytes, OPTIONAL, 0x20bu16.to_le_bytes());
    put(bytes, OPTIONAL + 16, entry.to_le_bytes());
    put(bytes, OPTIONAL + 24, IMAGE_BASE.to_le_bytes());
    put(bytes, OPTIONAL + 32, VIRTUAL_ALIGN.to_le_bytes());
    put(bytes, OPTIONAL + 36, FILE_ALIGN.to_le_bytes());
    put(bytes, OPTIONAL + 40, 6u16.to_le_bytes());
    put(bytes, OPTIONAL + 48, 6u16.to_le_bytes());
    put(bytes, OPTIONAL + 56, image_size.to_le_bytes());
    put(bytes, OPTIONAL + 60, header_size.to_le_bytes());
    put(bytes, OPTIONAL + 68, 3u16.to_le_bytes());
    put(
        bytes,
        OPTIONAL + 70,
        (if relocations { 0x140u16 } else { 0x100u16 }).to_le_bytes(),
    );
    put(bytes, OPTIONAL + 72, 0x100000u64.to_le_bytes());
    put(bytes, OPTIONAL + 80, 0x1000u64.to_le_bytes());
    put(bytes, OPTIONAL + 88, 0x100000u64.to_le_bytes());
    put(bytes, OPTIONAL + 96, 0x1000u64.to_le_bytes());
    put(bytes, OPTIONAL + 108, 16u32.to_le_bytes());
}

pub(super) fn put<const N: usize>(bytes: &mut [u8], offset: usize, value: [u8; N]) {
    bytes[offset..offset + N].copy_from_slice(&value);
}

pub(super) fn write_section(
    bytes: &mut [u8],
    at: usize,
    name: &[u8],
    place: Placement,
    flags: u32,
) {
    let name = &name[..name.len().min(8)];
    bytes[at..at + name.len()].copy_from_slice(name);
    put(bytes, at + 8, place.size.to_le_bytes());
    put(bytes, at + 12, place.rva.to_le_bytes());
    put(bytes, at + 16, place.raw_size.to_le_bytes());
    put(
        bytes,
        at + 20,
        (if place.raw_size == 0 {
            0
        } else {
            place.file as u32
        })
        .to_le_bytes(),
    );
    put(bytes, at + 36, flags.to_le_bytes());
}

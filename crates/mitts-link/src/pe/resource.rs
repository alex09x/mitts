/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{
    headers::{put, write_section, OPTIONAL},
    image::{align, FILE_ALIGN, VIRTUAL_ALIGN},
    placement::Placement,
};
use crate::bytes::{u16_at, u32_at, Result};

pub(super) fn attach(image: &mut Vec<u8>, manifest: &[u8], dll: bool) -> Result<()> {
    const HEADERS: usize = 0x80 + 4 + 20 + 240;
    const DATA: u32 = 88;
    let sections = usize::from(u16_at(image, 0x86)?);
    for i in 0..sections {
        let at = HEADERS + i * 40;
        if image
            .get(at..at + 8)
            .ok_or("truncated PE section header")?
            .starts_with(b".rsrc")
        {
            return Err("manifest embedding with input resources is not yet supported".into());
        }
    }
    let length = u32::try_from(manifest.len()).map_err(|_| "manifest exceeds PE limits")?;
    let size = DATA
        .checked_add(length)
        .ok_or("manifest exceeds PE limits")?;
    let raw_size = align(size, FILE_ALIGN)?;
    let file = align(
        u32::try_from(image.len()).map_err(|_| "PE file too large")?,
        FILE_ALIGN,
    )?;
    let rva = u32_at(image, OPTIONAL + 56)?;
    let end = file.checked_add(raw_size).ok_or("PE file too large")?;
    if end > 512 * 1024 * 1024 {
        return Err("PE output exceeds 512 MiB".into());
    }
    let image_size = align(
        rva.checked_add(size).ok_or("PE image too large")?,
        VIRTUAL_ALIGN,
    )?;
    image.resize(end as usize, 0);
    let place = Placement {
        rva,
        file: file as usize,
        size,
        raw_size,
        section: 0,
    };
    write_section(image, HEADERS + sections * 40, b".rsrc", place, 0x4000_0040);
    put(
        image,
        0x86,
        u16::try_from(sections + 1)
            .map_err(|_| "too many PE sections")?
            .to_le_bytes(),
    );
    put(image, OPTIONAL + 56, image_size.to_le_bytes());
    put(image, OPTIONAL + 128, rva.to_le_bytes());
    put(image, OPTIONAL + 132, size.to_le_bytes());
    let base = file as usize;
    for dir in [0usize, 24, 48] {
        put(image, base + dir + 14, 1u16.to_le_bytes());
    }
    put(image, base + 16, 24u32.to_le_bytes());
    put(image, base + 20, 0x8000_0018u32.to_le_bytes());
    put(
        image,
        base + 40,
        (if dll { 2u32 } else { 1u32 }).to_le_bytes(),
    );
    put(image, base + 44, 0x8000_0030u32.to_le_bytes());
    put(image, base + 64, 1033u32.to_le_bytes());
    put(image, base + 68, 72u32.to_le_bytes());
    put(
        image,
        base + 72,
        rva.checked_add(DATA)
            .ok_or("manifest RVA overflow")?
            .to_le_bytes(),
    );
    put(image, base + 76, length.to_le_bytes());
    image[base + DATA as usize..base + size as usize].copy_from_slice(manifest);
    Ok(())
}

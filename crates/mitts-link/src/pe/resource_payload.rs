/*
 * Mitts Link — PE resource payload lookup
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::headers::OPTIONAL;
use crate::bytes::{range, u16_at, u32_at, Result};

pub(super) fn read(image: &[u8], rva: u32, size: u32) -> Result<Vec<u8>> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let sections = usize::from(u16_at(image, 0x86)?);
    let headers = OPTIONAL + 240;
    for index in 0..sections {
        let at = headers + index * 40;
        range(at, 40, image.len())?;
        let start = u32_at(image, at + 12)?;
        let raw_size = u32_at(image, at + 16)?;
        let raw_file = u32_at(image, at + 20)?;
        let Some(relative) = rva.checked_sub(start) else {
            continue;
        };
        if relative.checked_add(size).is_none_or(|end| end > raw_size) {
            continue;
        }
        let file = raw_file
            .checked_add(relative)
            .ok_or("PE resource data offset overflow")?;
        let bytes = range(file as usize, size as usize, image.len())?;
        return Ok(image[bytes].to_vec());
    }
    Err("PE resource data is outside file-backed sections".into())
}

/*
 * Mitts Link — Input object section payload selection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::{ALLOC, NOBITS, PROGBITS, REL, RELA, STRTAB, SYMTAB, SYMTAB_SHNDX};
use crate::bytes::{index, range, u32_at, u64_at, Result};
use crate::groups;

pub(super) fn section_payload(
    header: &[u8; 64],
    headers: &[[u8; 64]],
    object_size: usize,
    preserved_names: &[u8],
) -> Result<Range<usize>> {
    let kind = u32_at(header, 4)?;
    if kind == NOBITS || kind == 0 {
        return Ok(0..0);
    }
    // Check file bounds even for sections whose contents are unused.
    let payload = range(
        index(u64_at(header, 24)?)?,
        index(u64_at(header, 32)?)?,
        object_size,
    )?;
    let allocated = u64_at(header, 8)? & ALLOC != 0;
    let metadata = matches!(kind, SYMTAB | SYMTAB_SHNDX | STRTAB | groups::GROUP);
    if allocated || metadata {
        return Ok(payload);
    }
    if kind == PROGBITS
        && !preserved_names.is_empty()
        && preserved_names
            .get(u32_at(header, 0)? as usize..)
            .is_some_and(|bytes| bytes.starts_with(b".rustc\0"))
    {
        return Ok(payload);
    }
    let target = match kind {
        RELA | REL => headers.get(u32_at(header, 44)? as usize),
        _ => None,
    };
    match target {
        Some(target) if u64_at(target, 8)? & ALLOC != 0 => Ok(payload),
        _ => Ok(0..0),
    }
}

pub(super) fn section_name_range(
    headers: &[[u8; 64]],
    names: usize,
    size: usize,
) -> Result<Range<usize>> {
    let header = headers
        .get(names)
        .ok_or("missing section name string table")?;
    if u32_at(header, 4)? != STRTAB {
        return Err("expected a section name string table".into());
    }
    section_payload(header, headers, size, &[])
}

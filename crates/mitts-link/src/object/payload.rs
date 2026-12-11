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

use super::{
    Section, ALLOC, EXEC, FINI_ARRAY, INIT_ARRAY, NOBITS, NOTE, PREINIT_ARRAY, PROGBITS, REL, RELA,
    RETAIN, STRTAB, SYMTAB, SYMTAB_SHNDX, WRITE,
};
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

pub(super) fn validate_section(s: &Section<'_>) -> Result<()> {
    if s.name == b".note.GNU-stack" && s.flags & EXEC != 0 {
        return Err("executable stack requests are unsupported".into());
    }
    if !s.allocated() {
        if s.thread_local() {
            return Err(format!(
                "TLS section {} must be allocated",
                String::from_utf8_lossy(s.name)
            ));
        }
        return Ok(());
    }
    let optional = RETAIN | groups::MEMBER;
    let supported_flags = ALLOC | WRITE | EXEC | optional | 0x10 | 0x20 | crate::tls::FLAG;
    let unwind = s.name == b".eh_frame";
    let note = s.kind == NOTE
        && match s.name {
            crate::startup::notes::PROPERTY => s.align == 8,
            crate::startup::notes::ABI_TAG => s.align == 4,
            _ => false,
        }
        && s.flags & !optional == ALLOC;
    let array = matches!(s.kind, PREINIT_ARRAY | INIT_ARRAY | FINI_ARRAY)
        && s.flags & !optional == (ALLOC | WRITE)
        && s.size.is_multiple_of(8)
        && matches!(s.entsize, 0 | 8);
    let known =
        matches!(s.kind, PROGBITS | NOBITS) || (unwind && s.kind == 0x7000_0001) || note || array;
    if !known
        || s.flags & !supported_flags != 0
        || s.flags & (WRITE | EXEC) == (WRITE | EXEC)
        || (s.thread_local()
            && (!matches!(s.kind, PROGBITS | NOBITS) || s.flags & (WRITE | EXEC) != WRITE))
        || s.kind == NOBITS && s.flags & WRITE == 0
        || (s.name.starts_with(b".eh_frame")
            && (!unwind || s.flags & !(ALLOC | optional) != 0 || s.kind == NOBITS))
        || !s.align.is_power_of_two()
        || s.align > 4096
    {
        return Err(format!(
            "unsupported allocated section {}",
            String::from_utf8_lossy(s.name)
        ));
    }
    Ok(())
}

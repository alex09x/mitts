/*
 * Mitts Link — Decode input compact unwind records
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;

use crate::bytes::{u32_at, u64_at, Result};

use super::super::live::LiveSections;
use super::super::object::{padded, Relocation, Section};
use super::super::resolve::{Inputs, Target};
use super::{Record, RECORD_SIZE};

pub(in crate::macho) fn function_range<'a>(
    inputs: &'a Inputs,
    oid: usize,
    section: &Section,
    r: Relocation,
) -> Result<(Target<'a>, u32)> {
    if r.kind != 0 || r.width != 8 || r.pc_relative {
        return Err("unsupported compact unwind relocation".into());
    }
    let function = with_addend(inputs, oid, section, r, inputs.unwind_function(oid, r)?)?;
    let Target::Section {
        object,
        section: code_section,
        offset: start,
        ..
    } = function
    else {
        return Err("compact unwind function must be defined in an input section".into());
    };
    let length = u32_at(&section.data, r.offset + 8)?;
    let code = &inputs.objects[object].sections[code_section];
    if code.segment != padded(b"__TEXT")
        || code.flags & 0x8000_0400 == 0
        || length == 0
        || start
            .checked_add(u64::from(length))
            .is_none_or(|end| end > code.size as u64)
    {
        return Err("compact unwind function is outside executable text".into());
    }
    Ok((function, length))
}

fn with_addend<'a>(
    inputs: &Inputs,
    oid: usize,
    section: &Section,
    r: Relocation,
    target: Target<'a>,
) -> Result<Target<'a>> {
    let addend = u64_at(&section.data, r.offset)? as i64;
    let addend = if r.external || r.number == 0 {
        addend
    } else {
        addend
            .checked_sub(inputs.objects[oid].sections[r.number - 1].address as i64)
            .ok_or("compact unwind addend overflow")?
    };
    match target {
        Target::Section {
            object,
            section,
            offset,
            weak_definition,
        } => Ok(Target::Section {
            object,
            section,
            weak_definition,
            offset: offset
                .checked_add_signed(addend)
                .ok_or("compact unwind reference overflows")?,
        }),
        target if addend == 0 => Ok(target),
        _ => Err("unsupported compact unwind pointer addend".into()),
    }
}

pub(super) fn read<'a>(
    inputs: &'a Inputs,
    live: &LiveSections,
    oid: usize,
    section: &Section,
) -> Result<Vec<Record<'a>>> {
    if !section.data.len().is_multiple_of(RECORD_SIZE) {
        return Err("truncated compact unwind entry".into());
    }
    let count = section.data.len() / RECORD_SIZE;
    let mut functions = vec![None; count];
    let mut discarded = vec![false; count];
    let mut fields = vec![0u8; count];
    for r in &section.relocations {
        let field = r.offset % RECORD_SIZE;
        if r.kind != 0 || r.width != 8 || r.pc_relative || !matches!(field, 0 | 16 | 24) {
            return Err("unsupported compact unwind relocation".into());
        }
        let index = r.offset / RECORD_SIZE;
        let used = fields
            .get_mut(index)
            .ok_or("compact unwind relocation outside its section")?;
        let bit = 1 << (field / 8);
        if *used & bit != 0 {
            return Err("overlapping compact unwind relocations".into());
        }
        *used |= bit;
        if field == 0 {
            let (function, length) = function_range(inputs, oid, section, *r)?;
            if let Target::Section {
                object, section, ..
            } = function
            {
                discarded[index] = !live.contains(object, section);
            }
            functions[index] = Some((function, length));
        }
    }
    let mut pointers = BTreeMap::new();
    for r in &section.relocations {
        if r.offset.is_multiple_of(RECORD_SIZE) || discarded[r.offset / RECORD_SIZE] {
            continue;
        }
        let target = with_addend(inputs, oid, section, *r, inputs.target(oid, *r)?)?;
        pointers.insert(r.offset, target);
    }
    (0..section.data.len())
        .step_by(RECORD_SIZE)
        .filter(|&offset| !discarded[offset / RECORD_SIZE])
        .map(|offset| {
            let (function, length) = functions[offset / RECORD_SIZE]
                .ok_or("missing compact unwind function reference")?;
            let encoding = u32_at(&section.data, offset + 12)?;
            let mut optional = |offset| -> Result<Option<Target<'a>>> {
                let pointer = pointers.remove(&offset);
                if pointer.is_none() && u64_at(&section.data, offset)? != 0 {
                    return Err("unrelocated compact unwind pointer".into());
                }
                Ok(pointer)
            };
            let personality = optional(offset + 16)?;
            let lsda = optional(offset + 24)?;
            Ok(Record {
                function,
                length,
                encoding,
                personality,
                lsda,
            })
        })
        .collect()
}

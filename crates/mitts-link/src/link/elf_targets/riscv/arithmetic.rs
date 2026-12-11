/*
 * Mitts Build — RISC-V load-address validation for arithmetic relocations
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;

use crate::bytes::Result;
use crate::elf::Machine;
use crate::object::Relocation;

use super::super::addresses::Relocator;
use super::{width, ADD64, ADD8, ALIGN, SET32, SET6, SUB6, SUB64, SUB8, TPREL_ADD};

enum Operation {
    Add,
    Subtract,
    Set,
}

impl Operation {
    fn from_kind(kind: u32) -> Option<Self> {
        match kind {
            ADD8..=ADD64 => Some(Self::Add),
            SUB8..=SUB64 | SUB6 => Some(Self::Subtract),
            SET6..=SET32 => Some(Self::Set),
            _ => None,
        }
    }

    fn apply(self, previous: u64, contribution: u64) -> u64 {
        match self {
            Self::Add => previous.wrapping_add(contribution),
            Self::Subtract => previous.wrapping_sub(contribution),
            Self::Set => contribution,
        }
    }
}

struct Field {
    width: usize,
    bias: u64,
}

pub(in crate::link::elf_targets) fn validate<I: Iterator<Item = (usize, Relocation)>>(
    relocate: &Relocator<'_, '_, '_>,
    relocations: impl Fn() -> I,
    names: &[String],
) -> Result<()> {
    let mut sections = BTreeMap::<(usize, usize), BTreeMap<u64, Field>>::new();
    let load_alignment = Machine::RiscV64.page_alignment();
    for (object, rela) in relocations() {
        let Some(operation) = Operation::from_kind(rela.kind) else {
            continue;
        };
        let bytes = width(rela.kind)?;
        // A page-aligned load address has no effect on the low six or eight bits.
        if bytes == 1 {
            continue;
        }
        let offset = relocate.alignment.offset(object, &rela)?;
        let field = sections
            .entry((object, rela.section))
            .or_default()
            .entry(offset)
            .or_insert(Field {
                width: bytes,
                bias: 0,
            });
        if field.width != bytes {
            return Err(overlap(&names[object], offset));
        }
        let target = relocate.targets.symbol(relocate.symbols, object, &rela)?;
        let contribution = if target.image_relative(relocate.symbols.objects) {
            load_alignment
        } else {
            0
        };
        field.bias = operation.apply(field.bias, contribution);
    }
    if sections.is_empty() {
        return Ok(());
    }
    for (&(object, _), fields) in &sections {
        for (&offset, field) in fields {
            let mask = u64::MAX >> (64 - field.width * 8);
            if field.bias & mask != 0 {
                return Err(format!(
                    "{}: RISC-V arithmetic relocation at {offset:#x} depends on the image load address",
                    names[object]
                ));
            }
        }
    }
    // The arithmetic is valid only while all writes touching its bytes act on
    // the same field. A partial write could invalidate the cancellation.
    for (object, rela) in relocations() {
        let Some(fields) = sections.get(&(object, rela.section)) else {
            continue;
        };
        if Machine::RiscV64.is_relocation_hint(rela.kind) || matches!(rela.kind, ALIGN | TPREL_ADD)
        {
            continue;
        }
        let offset = relocate.alignment.offset(object, &rela)?;
        let bytes = width(rela.kind)?;
        let end = offset
            .checked_add(bytes as u64)
            .ok_or("RISC-V relocation offset overflows")?;
        if let Some((&start, field)) = fields.range(..end).next_back() {
            if offset.saturating_sub(start) < field.width as u64
                && !(start == offset
                    && field.width == bytes
                    && Operation::from_kind(rela.kind).is_some())
            {
                return Err(overlap(&names[object], offset));
            }
        }
    }
    Ok(())
}

fn overlap(name: &str, offset: u64) -> String {
    format!("{name}: relocation overlaps a RISC-V arithmetic field at {offset:#x}")
}

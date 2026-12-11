/*
 * Mitts Build — mandatory RISC-V ELF instruction alignment
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;

use crate::bytes::{index, range, Result};
use crate::object::{Object, Relocation, Section, Symbol};

use super::ALIGN;

#[derive(Default)]
pub(in crate::link::static_elf) struct Alignment {
    objects: Vec<ObjectLayout>,
}

#[derive(Default)]
struct ObjectLayout {
    sections: BTreeMap<usize, SectionLayout>,
    symbol_values: Vec<u64>,
}

#[derive(Default)]
struct SectionLayout {
    bytes: Vec<u8>,
    padding: Vec<Padding>,
}

struct Padding {
    start: u64,
    end: u64,
    keep: u64,
    removed: u64,
}

impl Alignment {
    pub(in crate::link::static_elf) fn plan(
        objects: &[Object<'_>],
        names: &[String],
    ) -> Result<Self> {
        let mut layouts = Vec::with_capacity(objects.len());
        for (object, name) in objects.iter().zip(names) {
            layouts.push(ObjectLayout::plan(object).map_err(|error| format!("{name}: {error}"))?);
        }
        Ok(Self { objects: layouts })
    }

    pub(in crate::link::static_elf) fn install<'a>(
        &'a self,
        objects: &mut [Object<'a>],
    ) -> Result<()> {
        for (layout, object) in self.objects.iter().zip(objects) {
            for (&sid, adjusted) in &layout.sections {
                object.sections[sid].data = &adjusted.bytes;
                object.sections[sid].size = adjusted.bytes.len() as u64;
            }
            for symbol in &mut object.symbols {
                if let Some(section) = layout.sections.get(&(symbol.section as usize)) {
                    let end = symbol
                        .value
                        .checked_add(symbol.size)
                        .ok_or("symbol size overflows")?;
                    symbol.value = section.translate(symbol.value)?;
                    symbol.size = section.translate(end)? - symbol.value;
                }
            }
        }
        Ok(())
    }

    pub(in crate::link::static_elf) fn offset(
        &self,
        object: usize,
        rela: &Relocation,
    ) -> Result<u64> {
        match self.section(object, rela.section) {
            Some(section) => section.translate(rela.offset),
            None => Ok(rela.offset),
        }
    }

    pub(in crate::link::static_elf) fn addend(
        &self,
        object: usize,
        sid: usize,
        symbol: &Symbol<'_>,
        addend: i64,
    ) -> Result<i128> {
        let Some(section) = self.section(object, symbol.section as usize) else {
            return Ok(i128::from(addend));
        };
        // Apply removals to S+A as a whole. A section symbol plus an addend
        // may cross a padding block even when the symbol itself precedes it.
        let old = i128::from(self.objects[object].symbol_values[sid]) + i128::from(addend);
        let adjusted = if old < 0 {
            old
        } else {
            let old = u64::try_from(old).map_err(|_| "RISC-V symbol addend overflows")?;
            i128::from(section.translate(old)?)
        };
        Ok(adjusted - i128::from(symbol.value))
    }

    fn section(&self, object: usize, section: usize) -> Option<&SectionLayout> {
        self.objects.get(object)?.sections.get(&section)
    }
}

impl ObjectLayout {
    fn plan(object: &Object<'_>) -> Result<Self> {
        let mut sites = BTreeMap::<usize, Vec<Relocation>>::new();
        for table in object.relocations.tables() {
            if object.sections[table.section].allocated() {
                for relocation in table.iter().filter(|rela| rela.kind == ALIGN) {
                    sites.entry(table.section).or_default().push(relocation);
                }
            }
        }
        if sites.is_empty() {
            return Ok(Self::default());
        }
        let compressed = object.header.flags & 1 != 0;
        let sections = sites
            .into_iter()
            .map(|(sid, sites)| {
                SectionLayout::plan(&object.sections[sid], sites, compressed)
                    .map(|layout| (sid, layout))
                    .map_err(|error| {
                        format!(
                            "{}: {error}",
                            String::from_utf8_lossy(object.sections[sid].name)
                        )
                    })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            sections,
            symbol_values: object.symbols.iter().map(|symbol| symbol.value).collect(),
        })
    }
}

impl SectionLayout {
    fn plan(section: &Section<'_>, mut sites: Vec<Relocation>, compressed: bool) -> Result<Self> {
        if section.flags & crate::object::EXEC == 0 {
            return Err("R_RISCV_ALIGN must be in executable code".into());
        }
        sites.sort_unstable_by_key(|rela| rela.offset);
        let mut layout = Self::default();
        let mut consumed = 0;
        let mut removed = 0;
        let instruction_mask = if compressed { 1 } else { 3 };
        for site in sites {
            let available =
                u64::try_from(site.addend).map_err(|_| "negative R_RISCV_ALIGN padding")?;
            let alignment = available
                .checked_add(1)
                .and_then(u64::checked_next_power_of_two)
                .ok_or("R_RISCV_ALIGN padding overflows")?;
            let start = index(site.offset)?;
            let padding = range(start, index(available)?, section.data.len())?;
            if site.symbol != 0
                || alignment > section.align
                || start < consumed
                || available == 0
                || !valid_nops(&section.data[padding.clone()], compressed)
            {
                return Err("invalid R_RISCV_ALIGN padding".into());
            }
            let place = site.offset - removed;
            let keep = place.wrapping_neg() & (alignment - 1);
            if keep > available || keep & instruction_mask != 0 {
                return Err("R_RISCV_ALIGN has insufficient instruction padding".into());
            }
            layout
                .bytes
                .extend_from_slice(&section.data[consumed..start]);
            for _ in 0..keep / 4 {
                layout.bytes.extend_from_slice(&[0x13, 0, 0, 0]);
            }
            if keep & 2 != 0 {
                layout.bytes.extend_from_slice(&[0x01, 0]);
            }
            consumed = padding.end;
            removed += available - keep;
            layout.padding.push(Padding {
                start: site.offset,
                end: consumed as u64,
                keep,
                removed,
            });
        }
        layout.bytes.extend_from_slice(&section.data[consumed..]);
        Ok(layout)
    }

    fn translate(&self, offset: u64) -> Result<u64> {
        let next = self.padding.partition_point(|site| site.end <= offset);
        if self
            .padding
            .get(next)
            .is_some_and(|site| offset > site.start + site.keep)
        {
            return Err("a RISC-V reference points into removed alignment padding".into());
        }
        let removed = self.padding[..next].last().map_or(0, |site| site.removed);
        Ok(offset - removed)
    }
}

fn valid_nops(mut bytes: &[u8], compressed: bool) -> bool {
    while !bytes.is_empty() {
        bytes = if let Some(rest) = bytes.strip_prefix(&[0x13, 0, 0, 0]) {
            rest
        } else if let Some(rest) = bytes.strip_prefix(&[0x01, 0]).filter(|_| compressed) {
            rest
        } else {
            return false;
        };
    }
    true
}

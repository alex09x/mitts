/*
 * Mitts Link — ARM64 Mach-O relocation, GOT and branch stub encoding
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod instructions;

use std::collections::BTreeMap;

use crate::bytes::{range, u32_at, u64_at, Result};

use super::commands;
use super::layout::{Layout, Location};
use super::live::LiveSections;
use super::object::{Relocation, THREAD_DESCRIPTORS};
use super::resolve::{Inputs, Target};
use instructions::{adrp, branch, pageoff};

pub(super) struct Slots<'a> {
    entries: BTreeMap<Target<'a>, Slot>,
    pub stubs: usize,
}

#[derive(Default)]
struct Slot {
    got: usize,
    stub: Option<usize>,
    branch: bool,
}

#[derive(Default)]
pub(super) struct Fixups<'a> {
    pub rebase: Vec<u8>,
    pub bind: Vec<u8>,
    pub weak_binds: Vec<(&'a [u8], u8, usize, i64)>,
    pub imports: BTreeMap<(&'a [u8], usize), bool>,
}

impl<'a> Slots<'a> {
    pub fn new(
        inputs: &'a Inputs,
        live: &LiveSections,
        personalities: &[Target<'a>],
    ) -> Result<Self> {
        let mut entries = BTreeMap::<Target<'a>, Slot>::new();
        for &personality in personalities {
            entries.entry(personality).or_default();
        }
        for (oid, object) in inputs.objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if !live.contains(oid, sid) || section.compact_unwind() {
                    continue;
                }
                for (index, r) in section.relocations.iter().enumerate() {
                    let selected =
                        if r.kind == 1 && section.personalities.binary_search(&r.offset).is_ok() {
                            subtractor_pair(*r, section.relocations.get(index + 1).copied())?
                        } else if matches!(r.kind, 2 | 5..=9) {
                            *r
                        } else {
                            continue;
                        };
                    let target = inputs
                        .frame_target(oid, sid, selected)
                        .map_err(|error| format!("{}: {error}", object.name))?;
                    if r.kind == 2 && !target.branch_stub() {
                        continue;
                    }
                    entries.entry(target).or_default().branch |= r.kind == 2;
                }
            }
        }
        let mut stubs = 0;
        for (got, slot) in entries.values_mut().enumerate() {
            slot.got = got;
            if slot.branch {
                slot.stub = Some(stubs);
                stubs += 1;
            }
        }
        Ok(Self { entries, stubs })
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn got_address(&self, layout: &Layout, target: Target<'a>) -> Result<u64> {
        Ok(layout
            .got(
                self.entries
                    .get(&target)
                    .ok_or("missing Mach-O GOT entry")?
                    .got,
            )?
            .address)
    }
}

pub(super) fn apply<'a>(
    inputs: &'a Inputs,
    layout: &Layout,
    slots: &Slots<'a>,
    live: &LiveSections,
    bytes: &mut [u8],
) -> Result<Fixups<'a>> {
    let mut relocator = Relocator {
        inputs,
        layout,
        slots,
        bytes,
        fixups: Fixups::default(),
    };
    for (&target, slot) in &slots.entries {
        let got = layout.got(slot.got)?;
        relocator.pointer(got, target, 0)?;
        if let Some(index) = slot.stub {
            let stub = layout.stub(index)?;
            relocator.write(
                stub,
                &adrp(0x9000_0010, stub.address, got.address)?.to_le_bytes(),
            )?;
            relocator.write(
                layout.stub_word(index, 4)?,
                &pageoff(0xf940_0210, got.address)?.to_le_bytes(),
            )?;
            relocator.write(layout.stub_word(index, 8)?, &0xd61f_0200u32.to_le_bytes())?;
        }
    }
    for (oid, object) in inputs.objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if !live.contains(oid, sid) || section.compact_unwind() {
                continue;
            }
            relocator
                .section(oid, sid, &section.relocations)
                .map_err(|error| {
                    format!(
                        "{}: {}: {error}",
                        object.name,
                        super::object::label(&section.name)
                    )
                })?;
        }
    }
    Ok(relocator.fixups)
}

struct Relocator<'a, 'b> {
    inputs: &'a Inputs,
    layout: &'b Layout,
    slots: &'b Slots<'a>,
    bytes: &'b mut [u8],
    fixups: Fixups<'a>,
}

impl<'a> Relocator<'a, '_> {
    fn section(&mut self, oid: usize, sid: usize, records: &[Relocation]) -> Result<()> {
        let mut records = records.iter().copied();
        while let Some(mut r) = records.next() {
            let mut addend = 0;
            if r.kind == 10 {
                let offset = r.offset;
                addend = i64::from(((r.number as i32) << 8) >> 8);
                r = records
                    .next()
                    .ok_or("missing relocation after ARM64_RELOC_ADDEND")?;
                if r.offset != offset || !matches!(r.kind, 2..=4) {
                    return Err("invalid ARM64_RELOC_ADDEND pair".into());
                }
            }
            let loc = self.layout.section(oid, sid, r.offset)?;
            let target = self.inputs.frame_target(oid, sid, r)?;
            let start = loc.file_offset.ok_or("relocation in a zero-fill section")?;
            match r.kind {
                0 if r.width == 8 && !r.pc_relative => {
                    let raw = u64_at(self.bytes, start)? as i64;
                    if !r.external && r.number != 0 {
                        let original = self.inputs.objects[oid].sections[r.number - 1].address;
                        addend = raw
                            .checked_sub(original as i64)
                            .ok_or("local pointer addend overflow")?;
                    } else {
                        addend = raw;
                    }
                    let descriptor =
                        self.inputs.objects[oid].sections[sid].kind() == THREAD_DESCRIPTORS;
                    if descriptor && r.offset % 24 == 16 {
                        let value = self
                            .layout
                            .thread_offset(target)?
                            .checked_add_signed(addend)
                            .ok_or("Mach-O TLV descriptor offset overflows")?;
                        self.write(loc, &value.to_le_bytes())?;
                    } else if descriptor && !r.offset.is_multiple_of(24) {
                        return Err("unexpected Mach-O TLV descriptor relocation".into());
                    } else {
                        self.pointer(loc, target, addend)?;
                    }
                }
                1 => {
                    let plus =
                        self.inputs
                            .frame_target(oid, sid, subtractor_pair(r, records.next())?)?;
                    let minus = self.layout.address(target)?;
                    let personalities = &self.inputs.objects[oid].sections[sid].personalities;
                    if personalities.binary_search(&r.offset).is_ok() {
                        if r.width != 4 {
                            return Err(
                                "Mach-O CIE personality reference must be four bytes".into()
                            );
                        }
                        // The indirect CIE encoding reads a PC-relative GOT
                        // displacement, rather than the personality's text address.
                        let raw = u32_at(self.bytes, start)? as i32 as i64;
                        if minus.checked_add_signed(-raw) != Some(loc.address) {
                            return Err("noncanonical Mach-O CIE personality reference".into());
                        }
                        let slot = self
                            .slots
                            .entries
                            .get(&plus)
                            .ok_or("missing CIE personality GOT entry")?;
                        let address = self.layout.got(slot.got)?.address;
                        let value = i32::try_from(i128::from(address) - i128::from(loc.address))
                            .map_err(|_| "Mach-O CIE personality displacement overflows")?;
                        self.write(loc, &value.to_le_bytes())?;
                        continue;
                    }
                    let plus = self.layout.address(plus)?;
                    let delta = i128::from(plus) - i128::from(minus);
                    if r.width == 4 {
                        let raw = u32_at(self.bytes, start)? as i32;
                        let value = i32::try_from(delta + i128::from(raw))
                            .map_err(|_| "32-bit Mach-O subtraction overflows")?;
                        self.write(loc, &value.to_le_bytes())?;
                    } else {
                        let raw = u64_at(self.bytes, start)? as i64;
                        let value = i64::try_from(delta + i128::from(raw))
                            .map_err(|_| "64-bit Mach-O subtraction overflows")?;
                        self.write(loc, &value.to_le_bytes())?;
                    }
                }
                7 if r.width == 4 && r.external && r.pc_relative => {
                    let original = self.inputs.objects[oid].symbols[r.number].value;
                    let raw = u32_at(self.bytes, start)? as i32;
                    // The object field already contains its original
                    // section-relative difference. Recompute it against GOT.
                    let addend = i128::from(raw) - i128::from(original) + r.offset as i128;
                    let slot = self
                        .slots
                        .entries
                        .get(&target)
                        .ok_or("missing Mach-O GOT entry")?;
                    let address = self.layout.got(slot.got)?.address;
                    let value =
                        i32::try_from(i128::from(address) - i128::from(loc.address) + addend)
                            .map_err(|_| "Mach-O GOT displacement overflows")?;
                    self.write(loc, &value.to_le_bytes())?;
                }
                2..=6 | 8 | 9 if r.width == 4 && r.external => {
                    self.instruction(loc, target, r, addend)?;
                }
                _ => {
                    return Err(format!(
                        "unsupported Mach-O ARM64 relocation {} ({} bytes)",
                        r.kind, r.width
                    ))
                }
            }
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        loc: Location,
        target: Target<'a>,
        r: Relocation,
        addend: i64,
    ) -> Result<()> {
        let word = u32_at(
            self.bytes,
            loc.file_offset.ok_or("relocation in a zero-fill section")?,
        )?;
        if r.pc_relative != matches!(r.kind, 2 | 3 | 5 | 8) {
            return Err("invalid ARM64 instruction relocation PC-relative flag".into());
        }
        let slot = || {
            self.slots
                .entries
                .get(&target)
                .ok_or("missing Mach-O indirect slot")
        };
        let address = match r.kind {
            2 if target.branch_stub() => {
                if addend != 0 || word & 0x03ff_ffff != 0 {
                    return Err("Mach-O imported branch has a nonzero addend".into());
                }
                self.layout
                    .stub(slot()?.stub.ok_or("missing Mach-O branch stub")?)?
                    .address
            }
            5 | 6 | 8 | 9 => self.layout.got(slot()?.got)?.address,
            _ => self.layout.address(target)?,
        };
        let address = address
            .checked_add_signed(addend)
            .ok_or("Mach-O relocation addend overflows")?;
        let value = match r.kind {
            2 => branch(word, loc.address, address)?,
            3 | 5 | 8 => adrp(word, loc.address, address)?,
            4 | 6 | 9 => pageoff(word, address)?,
            _ => unreachable!(),
        };
        self.write(loc, &value.to_le_bytes())
    }

    fn pointer(&mut self, loc: Location, target: Target<'a>, addend: i64) -> Result<()> {
        if let Some(name) = target.weak_name() {
            self.fixups
                .weak_binds
                .push((name, loc.segment, loc.within_segment, addend));
        }
        match target {
            Target::Import {
                library,
                name,
                weak,
                ..
            } => {
                if !loc.writable {
                    return Err("dyld binding requires a writable section".into());
                }
                commands::bind(
                    &mut self.fixups.bind,
                    loc.segment,
                    loc.within_segment,
                    Some(library + 1),
                    name,
                    weak,
                    addend,
                );
                self.fixups
                    .imports
                    .entry((name, library))
                    .and_modify(|old| *old &= weak)
                    .or_insert(weak);
                self.write(loc, &[0; 8])
            }
            _ => {
                // An unsigned 64-bit relocation keeps the full word. Darwin
                // C++ RTTI uses the high bit to mark non-unique type names.
                let value = self.layout.address(target)?.wrapping_add_signed(addend);
                if matches!(target, Target::Section { .. } | Target::ImageBase) {
                    if !loc.writable {
                        return Err("dyld rebasing requires a writable section".into());
                    }
                    commands::rebase(&mut self.fixups.rebase, loc.segment, loc.within_segment);
                }
                self.write(loc, &value.to_le_bytes())
            }
        }
    }

    fn write(&mut self, loc: Location, data: &[u8]) -> Result<()> {
        let offset = loc.file_offset.ok_or("relocation in a zero-fill section")?;
        let target = range(offset, data.len(), self.bytes.len())?;
        self.bytes[target].copy_from_slice(data);
        Ok(())
    }
}

fn subtractor_pair(minus: Relocation, plus: Option<Relocation>) -> Result<Relocation> {
    let plus = plus.ok_or("missing UNSIGNED after SUBTRACTOR")?;
    if plus.kind != 0
        || plus.offset != minus.offset
        || plus.width != minus.width
        || minus.pc_relative
        || plus.pc_relative
        || !matches!(minus.width, 4 | 8)
        || !minus.external
        || !plus.external
    {
        return Err("invalid Mach-O SUBTRACTOR pair".into());
    }
    Ok(plus)
}

/*
 * Mitts Link — Function atoms of Mach-O text sections
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! With `MH_SUBSECTIONS_VIA_SYMBOLS`, every non-alternate symbol in a text
//! section starts an atom. Splitting such sections into consecutive input
//! sections lets `-dead_strip` drop single functions. A cut is made only
//! where nothing in the object can observe it: no unwind range, relocation
//! field or unmodeled section-relative reference may cross it. Pieces keep
//! their input addresses and alignment, so an output with every piece live
//! is byte-for-byte the unsplit layout.

use std::collections::BTreeSet;

use super::super::compact_unwind::{records::function_range, RECORD_SIZE};
use super::super::resolve::{Inputs, Target};
use super::{padded, Object, Relocation, Section, SymbolKind};
use crate::bytes::{u32_at, u64_at, Result};

const ADDEND: u8 = 10;

pub(in super::super) fn split_functions(inputs: &mut Inputs) -> Result<()> {
    let mut protected = vec![BTreeSet::new(); inputs.objects.len()];
    let mut unwind_ranges = vec![Vec::new(); inputs.objects.len()];
    for (oid, object) in inputs.objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            for (index, r) in section.relocations.iter().enumerate() {
                if section.compact_unwind() && r.offset.is_multiple_of(RECORD_SIZE) {
                    let (function, length) = function_range(inputs, oid, section, *r)
                        .map_err(|error| format!("{}: {error}", object.name))?;
                    if let Target::Section {
                        object,
                        section: code_section,
                        offset,
                        ..
                    } = function
                    {
                        let code = &inputs.objects[object].sections[code_section];
                        let start = code
                            .address
                            .checked_add(offset)
                            .ok_or("compact unwind range overflows")?;
                        let end = start
                            .checked_add(u64::from(length))
                            .ok_or("compact unwind range overflows")?;
                        unwind_ranges[object].push((start, end));
                        if r.external && has_symbol_addend(section, index, r) {
                            // Keep the symbol and its displaced address together.
                            protected[object].insert(code_section);
                        }
                    }
                    continue;
                }
                let relocated_frame = section.name == padded(b"__eh_frame")
                    && section.frames[..section.frames.partition_point(|fde| fde.pc <= r.offset)]
                        .last()
                        .is_some_and(|fde| r.offset < fde.address_field_end());
                if r.kind == ADDEND
                    || !(relocated_frame || r.external && has_symbol_addend(section, index, r))
                {
                    continue;
                }
                if let Ok(Target::Section {
                    object, section, ..
                }) = inputs.frame_target(oid, sid, *r)
                {
                    if text(&inputs.objects[object].sections[section]) {
                        // A displacement or relocated FDE may reach a different atom.
                        protected[object].insert(section);
                    }
                }
            }
        }
    }
    for ((object, protected), ranges) in inputs.objects.iter_mut().zip(protected).zip(unwind_ranges)
    {
        object.split_functions(&protected, ranges);
    }
    Ok(())
}

fn has_symbol_addend(section: &Section, index: usize, relocation: &Relocation) -> bool {
    let previous = index.checked_sub(1).map(|i| &section.relocations[i]);
    if previous.is_some_and(|r| r.kind == ADDEND && r.offset == relocation.offset && r.number != 0)
    {
        return true;
    }
    match (relocation.kind, relocation.width) {
        (0 | 1, 8) => u64_at(&section.data, relocation.offset).is_ok_and(|addend| addend != 0),
        (1, 4) => u32_at(&section.data, relocation.offset).is_ok_and(|addend| addend != 0),
        (0, 4) if previous.is_some_and(|r| r.kind == 1 && r.offset == relocation.offset) => {
            u32_at(&section.data, relocation.offset).is_ok_and(|addend| addend != 0)
        }
        (kind @ 2..=4, 4) => {
            let mask = match kind {
                2 => 0x03ff_ffff,
                3 => 0x60ff_ffe0,
                _ => 0x003f_fc00,
            };
            u32_at(&section.data, relocation.offset).is_ok_and(|word| word & mask != 0)
        }
        _ => false,
    }
}

impl Object {
    fn split_functions(&mut self, protected: &BTreeSet<usize>, unwind_ranges: Vec<(u64, u64)>) {
        if !self.subsections {
            return;
        }
        let Some(cuts) = self.cuts(protected, unwind_ranges) else {
            return;
        };
        if cuts.iter().all(Vec::is_empty) {
            return;
        }
        let starts: Vec<Vec<usize>> = cuts
            .into_iter()
            .map(|set| std::iter::once(0).chain(set).collect())
            .collect();
        // Old section index -> first new index.
        let mut first = Vec::with_capacity(starts.len());
        let mut next = 0;
        for pieces in &starts {
            first.push(next);
            next += pieces.len();
        }
        // Cuts are interior, so an offset at a cut starts the next piece and
        // the section end stays in the last one.
        let piece = |sid: usize, offset: u64| first[sid] + piece_index(&starts[sid], offset);
        for symbol in &mut self.symbols {
            if let SymbolKind::Section(sid) = symbol.kind {
                let offset = symbol.value - self.sections[sid].address;
                symbol.kind = SymbolKind::Section(piece(sid, offset));
            }
        }
        let old = std::mem::take(&mut self.sections);
        let addresses: Vec<_> = old.iter().map(|section| section.address).collect();
        self.sections.reserve(next);
        for (mut section, pieces) in old.into_iter().zip(&starts) {
            for r in section.relocations.iter_mut().filter(|r| local(r)) {
                let target = r.number - 1;
                let raw = u64_at(&section.data, r.offset).unwrap_or_default();
                // Unsplit targets map to their only piece whatever the value.
                let offset = raw.wrapping_sub(addresses[target]);
                r.number = piece(target, offset) + 1;
            }
            if pieces.len() == 1 {
                self.sections.push(section);
                continue;
            }
            let mut by_piece = vec![Vec::new(); pieces.len()];
            // Preserve the original order within each piece, including pairs.
            for mut r in std::mem::take(&mut section.relocations) {
                let index = piece_index(pieces, r.offset as u64);
                r.offset -= pieces[index];
                by_piece[index].push(r);
            }
            for ((index, &start), relocations) in pieces.iter().enumerate().zip(by_piece) {
                let end = pieces.get(index + 1).copied().unwrap_or(section.size);
                self.sections.push(Section {
                    segment: section.segment,
                    name: section.name,
                    address: section.address + start as u64,
                    size: end - start,
                    align: section.align,
                    align_bias: start & ((1usize << section.align) - 1),
                    flags: section.flags,
                    data: section.data[start..end].to_vec(),
                    relocations,
                    personalities: Vec::new(),
                    frames: Vec::new(),
                });
            }
        }
    }

    /// Validated cut offsets per section, or `None` when the object has a
    /// shape this model does not cover and must keep whole sections.
    fn cuts(
        &self,
        protected: &BTreeSet<usize>,
        mut ranges: Vec<(u64, u64)>,
    ) -> Option<Vec<Vec<usize>>> {
        if self
            .sections
            .iter()
            .any(|s| s.address.checked_add(s.size as u64).is_none())
        {
            return None;
        }
        let mut cuts = vec![Vec::new(); self.sections.len()];
        let mut splittable: Vec<bool> = self
            .sections
            .iter()
            .enumerate()
            .map(|(sid, section)| text(section) && !protected.contains(&sid))
            .collect();
        for symbol in &self.symbols {
            let SymbolKind::Section(sid) = symbol.kind else {
                continue;
            };
            let section = &self.sections[sid];
            let offset = symbol.value.checked_sub(section.address)? as usize;
            if offset > section.size {
                return None;
            }
            if splittable[sid]
                && offset > 0
                && offset < section.size
                && offset.is_multiple_of(4)
                && !symbol.alt_entry
                && !matches!(symbol.name.first(), Some(b'L' | b'l'))
            {
                cuts[sid].push(offset);
            }
        }
        // Function ranges named by unwind metadata stay in one atom.
        for (sid, section) in self.sections.iter().enumerate() {
            let instructions = text(section);
            for r in &section.relocations {
                if instructions {
                    // POINTER_TO_GOT includes the original section-relative offset.
                    if r.kind == 7 {
                        splittable[sid] = false;
                    }
                    // A cut is instruction-aligned. Relocations contained
                    // within one instruction cannot cross one.
                    if r.offset % 4 + r.width > 4 {
                        let start = section.address.checked_add(r.offset as u64)?;
                        ranges.push((start, start.checked_add(r.width as u64)?));
                    }
                }
                if !local(r) {
                    continue;
                }
                let target = self.sections.get(r.number - 1)?;
                let valid = r.kind == 0 && r.width == 8 && !r.pc_relative;
                if !valid
                    || !(target.address..=target.address.checked_add(target.size as u64)?)
                        .contains(&u64_at(&section.data, r.offset).ok()?)
                {
                    splittable[r.number - 1] = false;
                }
            }
            if section.name == padded(b"__eh_frame") {
                let mut offsets: Vec<_> = section.relocations.iter().map(|r| r.offset).collect();
                offsets.sort_unstable();
                for frame in &section.frames {
                    let first = offsets.partition_point(|&offset| offset < frame.pc);
                    if let Some(&offset) = offsets.get(first) {
                        if offset < frame.range_field() {
                            // Its initial PC target was protected before splitting.
                            continue;
                        }
                        if offset < frame.address_field_end() {
                            // The raw PC has no link edge and its length is unknown.
                            return None;
                        }
                    }
                    let (start, end) = frame.addresses(&section.data, section.address).ok()?;
                    for (code, splittable) in self.sections.iter().zip(&mut splittable) {
                        if start < code.address + code.size as u64 && code.address < end {
                            // A raw PC doesn't provide a relocation to keep its atom live.
                            *splittable = false;
                        }
                    }
                }
            }
        }
        let protected = merge_overlaps(ranges);
        for (sid, set) in cuts.iter_mut().enumerate() {
            let section = &self.sections[sid];
            if !splittable[sid] {
                set.clear();
                continue;
            }
            set.sort_unstable();
            set.dedup();
            set.retain(|&cut| {
                let at = section.address + cut as u64;
                let i = protected.partition_point(|&(_, end)| end <= at);
                protected.get(i).is_none_or(|&(start, _)| at <= start)
            });
        }
        Some(cuts)
    }
}

fn piece_index(starts: &[usize], offset: u64) -> usize {
    starts.partition_point(|&start| start as u64 <= offset) - 1
}

fn merge_overlaps(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges.into_iter().filter(|(start, end)| start < end) {
        match merged.last_mut() {
            // Touching ranges still permit a cut at their common endpoint.
            Some((_, previous_end)) if start < *previous_end => {
                *previous_end = (*previous_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn local(r: &Relocation) -> bool {
    !r.external && r.number != 0 && r.kind != ADDEND
}

fn text(section: &Section) -> bool {
    section.segment == padded(b"__TEXT")
        && section.kind() == 0
        && section.flags & 0x8000_0000 != 0
        && !section.omitted()
        && !section.data.is_empty()
}

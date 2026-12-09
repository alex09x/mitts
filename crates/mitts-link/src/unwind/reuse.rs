/*
 * Mitts Link — Unwind fields that can follow a resized code section
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::num::NonZeroU32;
use std::ops::Range;

use super::records::FrameRecord;
use super::Unwind;
use crate::object::{Object, Relocation, UNDEF};

const MAX_FRAME_ANCHOR_BYTES: usize = 4 * 1024 * 1024;

struct InputAnchors {
    input: (usize, usize),
    anchors: Vec<FrameAnchor>,
}

pub(super) struct FrameAnchors {
    inputs: Vec<InputAnchors>,
    budget: usize,
}

impl Default for FrameAnchors {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            budget: MAX_FRAME_ANCHOR_BYTES,
        }
    }
}

impl FrameAnchors {
    pub(super) fn record_input(
        &mut self,
        object: usize,
        section: usize,
        count: usize,
    ) -> Option<()> {
        let records = count.checked_mul(size_of::<FrameAnchor>())?;
        let available = self.budget.checked_sub(records)?;
        if self.inputs.len() == self.inputs.capacity() {
            let growth = self
                .inputs
                .capacity()
                .max(16)
                .min(available / size_of::<InputAnchors>());
            if growth == 0 {
                return None;
            }
            self.inputs.try_reserve_exact(growth).ok()?;
            self.budget -= growth * size_of::<InputAnchors>();
        }
        let anchors = FrameAnchor::for_records(count, &mut self.budget)?;
        self.inputs.push(InputAnchors {
            input: (object, section),
            anchors,
        });
        Some(())
    }

    fn index(&self, object: usize, section: usize) -> Option<usize> {
        self.inputs
            .binary_search_by_key(&(object, section), |entry| entry.input)
            .ok()
    }

    pub(super) fn get_mut(&mut self, object: usize, section: usize) -> Option<&mut [FrameAnchor]> {
        let index = self.index(object, section)?;
        Some(&mut self.inputs[index].anchors)
    }

    fn get(&self, object: usize, section: usize) -> Option<&[FrameAnchor]> {
        Some(&self.inputs[self.index(object, section)?].anchors)
    }
}

pub(crate) struct FramePatch {
    pub(crate) section: usize,
    pub(crate) range: Range<usize>,
    pub(crate) code_section: Option<FrameCode>,
}

#[derive(Clone, Copy)]
pub(crate) struct FrameCode(NonZeroU32);

impl FrameCode {
    const DEAD: u32 = 1 << 31;

    pub(crate) fn from_word(word: u32) -> Option<Self> {
        NonZeroU32::new(word & !Self::DEAD)?;
        Some(Self(NonZeroU32::new(word)?))
    }

    pub(crate) fn word(self) -> u32 {
        self.0.get()
    }

    pub(crate) fn section(self) -> usize {
        (self.word() & !Self::DEAD) as usize
    }

    pub(crate) fn dead(self) -> bool {
        self.word() & Self::DEAD != 0
    }
}

#[derive(Clone, Copy, Default)]
enum Anchor {
    #[default]
    Missing,
    Local(NonZeroU32),
    Unsupported,
}

#[derive(Clone, Copy, Default)]
pub(super) struct FrameAnchor {
    target: Anchor,
    relocated_instructions: bool,
}

impl FrameAnchor {
    pub(super) fn for_records(count: usize, budget: &mut usize) -> Option<Vec<Self>> {
        let remaining = budget.checked_sub(count.checked_mul(size_of::<Self>())?)?;
        let mut anchors = Vec::new();
        anchors.try_reserve_exact(count).ok()?;
        anchors.resize(count, Self::default());
        *budget = remaining;
        Some(anchors)
    }

    pub(super) fn observe(
        &mut self,
        record: &FrameRecord,
        object: &Object<'_>,
        relocation: &Relocation,
    ) {
        let Some(fde) = &record.fde else { return };
        if relocation.offset >= record.instructions().start as u64 {
            self.relocated_instructions = true;
        }
        if relocation.offset != (record.start + 8) as u64 {
            return;
        }
        let unique = matches!(self.target, Anchor::Missing);
        self.target = Anchor::Unsupported;
        let symbol = &object.symbols[relocation.symbol];
        // Only one local, zero-offset PC relocation can bind a whole-section FDE.
        if unique
            && relocation.kind == 2
            && relocation.addend == 0
            && symbol.binding == 0
            && symbol.value == 0
            && symbol.section != UNDEF
            && fde.length > 0
            && object
                .sections
                .get(usize::from(symbol.section))
                .is_some_and(|section| fde.length as u64 == section.size)
        {
            self.target =
                Anchor::Local(NonZeroU32::new(u32::from(symbol.section)).expect("nonzero section"));
        }
    }
}

impl Unwind {
    pub(crate) fn visit_patchable_frames(
        &self,
        object_id: usize,
        padded_code: &[usize],
        dead_code: impl Fn(usize) -> bool,
        mut emit: impl FnMut(FramePatch) -> Option<()>,
    ) -> Option<()> {
        let start = self
            .inputs
            .partition_point(|input| input.object < object_id);
        for input in self.inputs[start..]
            .iter()
            .take_while(|input| input.object == object_id)
        {
            let Some(anchors) = self.anchors.get(object_id, input.section) else {
                continue;
            };
            for (id, anchor) in anchors.iter().enumerate() {
                let Anchor::Local(code) = anchor.target else {
                    continue;
                };
                let dead = !input.keeps_record(id);
                let section = code.get() as usize;
                let eligible = if dead {
                    dead_code(section)
                } else {
                    padded_code.binary_search(&section).is_ok()
                };
                if !eligible {
                    continue;
                }
                let record = &input.records.entries[id];
                emit(FramePatch {
                    section: input.section,
                    range: record.start + 12..record.start + 16,
                    code_section: FrameCode::from_word(
                        code.get() | if dead { FrameCode::DEAD } else { 0 },
                    ),
                })?;
                // A full link copies this instruction stream verbatim, except
                // when it contains relocation destinations.
                let range = record.instructions();
                if !anchor.relocated_instructions && !range.is_empty() {
                    emit(FramePatch {
                        section: input.section,
                        range,
                        code_section: None,
                    })?;
                }
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameAnchor, FrameAnchors, InputAnchors};

    #[test]
    fn frame_anchor_storage_has_one_budget_across_input_sections() {
        let mut anchors = FrameAnchors {
            inputs: Vec::new(),
            budget: 2 * size_of::<InputAnchors>() + 3 * size_of::<FrameAnchor>(),
        };
        assert!(anchors.record_input(0, 1, 2).is_some());
        assert!(anchors.record_input(0, 2, 2).is_none());
        assert!(anchors.record_input(1, 1, 1).is_some());
        assert_eq!(anchors.budget, 0);
        assert_eq!(anchors.get(0, 1).unwrap().len(), 2);
        assert!(anchors.get(0, 2).is_none());
        assert_eq!(anchors.get(1, 1).unwrap().len(), 1);
    }
}

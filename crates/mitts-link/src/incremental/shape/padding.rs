/*
 * Mitts Link — Shape checks for variable section tails
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{Location, Patch};
use crate::bytes::u32_at;
use crate::image::resizable;
use crate::incremental::{dead, DeadSection};
use crate::object::{Object, Section, Symbol, EXEC};

#[derive(Clone, Copy)]
pub(super) struct Slot {
    pub(super) capacity: u64,
    pub(super) resized: bool,
}

pub(super) fn slot<'a>(
    section: &Section<'_>,
    mut edits: impl DoubleEndedIterator<Item = (Location, &'a Patch)>,
) -> Option<Option<Slot>> {
    let Some((at, patch)) = edits.next_back() else {
        return Some(None);
    };
    if edits.any(|(_, patch)| patch.padding.capacity != 0) {
        return None;
    }
    if patch.padding.capacity == 0 {
        return Some(None);
    }
    let len = section.data.len().checked_sub(at.offset)?;
    if !resizable(section)
        || section.size != section.data.len() as u64
        || !patch.padding.allows(len)
    {
        return None;
    }
    Some(Some(Slot {
        capacity: at.offset.checked_add(patch.capacity())? as u64,
        resized: len != patch.len,
    }))
}

pub(super) fn symbol_size(
    symbol: &Symbol<'_>,
    section: &Section<'_>,
    slot: Slot,
) -> Option<(bool, u64)> {
    let code = section.flags & EXEC != 0;
    if slot.resized && symbol.value > section.size {
        return None;
    }
    let whole_section =
        symbol.value == 0 && symbol.size == section.size && symbol.kind == if code { 2 } else { 1 };
    Some((
        whole_section,
        if whole_section {
            slot.capacity
        } else {
            symbol.size
        },
    ))
}

pub(super) fn validate_frame_lengths<'a>(
    object: &Object<'_>,
    edits: impl Iterator<Item = (Location, &'a Patch)>,
    slots: &[Option<Slot>],
    dead_sections: &[DeadSection],
) -> Option<()> {
    for (at, patch) in edits {
        let Some(code) = patch.fde_code_section else {
            continue;
        };
        let section = code.section();
        if code.dead() {
            dead::find(dead_sections, section)?;
        } else {
            slots.get(section).copied().flatten()?;
        }
        let frame = object.sections.get(at.section)?;
        let code = object.sections.get(section)?;
        let length = u32_at(frame.data, at.offset).ok()?;
        if frame.name != b".eh_frame"
            || code.flags & EXEC == 0
            || length == 0
            || length > i32::MAX as u32
            || u64::from(length) != code.size
        {
            return None;
        }
    }
    Some(())
}

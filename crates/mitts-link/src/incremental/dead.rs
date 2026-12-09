/*
 * Mitts Link — Verify sections discarded by garbage collection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::copy_only;
use crate::gc::LiveSections;
use crate::input::{InputPlan, Inputs};
use crate::object::{RelocationTable, Section, EXEC, WRITE};

const MAX_DEAD_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct DeadSection {
    pub(crate) section: usize,
    pub(crate) minimum: u64,
}

pub(crate) fn collect(
    plan: &InputPlan,
    inputs: &Inputs<'_>,
    live: &LiveSections,
) -> Option<Vec<Vec<DeadSection>>> {
    let mut budget = MAX_DEAD_BYTES.checked_sub(
        plan.files
            .len()
            .checked_mul(size_of::<Vec<DeadSection>>())?,
    )?;
    let mut dead = Vec::new();
    dead.try_reserve_exact(plan.files.len()).ok()?;
    dead.resize_with(plan.files.len(), Vec::new);
    for (object, (input, file)) in inputs.objects.iter().zip(&inputs.standalone).enumerate() {
        let Some(file) = *file else { continue };
        let sections = &mut dead[file];
        for (section, data) in input.sections.iter().enumerate() {
            if data.discarded || !can_ignore(data) || live.contains(object, section) {
                continue;
            }
            let minimum = if data.flags & EXEC != 0 {
                let Some(minimum) = live.fde_minimum(object, section) else {
                    continue;
                };
                minimum
            } else {
                0
            };
            if sections.len() == sections.capacity() {
                let count = sections.capacity().max(16);
                budget = budget.checked_sub(count.checked_mul(size_of::<DeadSection>())?)?;
                sections.try_reserve_exact(count).ok()?;
            }
            sections.push(DeadSection { section, minimum });
        }
    }
    Some(dead)
}

pub(super) fn find(sections: &[DeadSection], section: usize) -> Option<&DeadSection> {
    sections
        .binary_search_by_key(&section, |entry| entry.section)
        .ok()
        .map(|index| &sections[index])
}

pub(super) fn can_ignore(section: &Section<'_>) -> bool {
    copy_only(section) && section.flags & WRITE == 0
}

pub(super) fn targets(table: &RelocationTable<'_>) -> Option<Vec<(usize, u32)>> {
    let mut targets = Vec::new();
    targets.try_reserve_exact(table.iter().size_hint().0).ok()?;
    for relocation in table.iter().filter(|relocation| relocation.kind != 0) {
        targets.push((relocation.symbol, relocation.kind));
    }
    targets.sort_unstable();
    targets.dedup();
    Some(targets)
}

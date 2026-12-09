/*
 * Mitts Link — Replay PC-relative relocations in an edited code section
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::ops::Range;

use super::shape::{Location, VerificationBudget};
use super::{copy_only, Patch};
use crate::bytes::u32_at;
use crate::got::{GOTPCREL, GOTPCRELX, REX_GOTPCRELX};
use crate::object::{Object, Relocation, RelocationTable, WRITE};

mod targets;
pub(super) use targets::{Target, Targets, TARGET_BYTES};

pub(super) const MAX_PLANS: usize = 2048;
pub(super) const MAX_TARGETS: usize = 1024;
const MAX_WRITES: usize = 8192;
const MAX_CODE_BYTES: usize = 1024 * 1024;

pub(super) struct Plan {
    pub(super) section: usize,
    pub(super) output: usize,
    pub(super) len: usize,
    pub(super) extent: usize,
    pub(super) table_digest: [u8; 32],
    // Lookup order is separate from the first-use order that allocates slots.
    pub(super) targets: Targets,
}

#[derive(Clone, Copy)]
struct Site {
    offset: usize,
    addend: i64,
    old_offset: usize,
    old_addend: i64,
}

pub(super) struct Update {
    output: usize,
    extent: usize,
    bytes: Vec<u8>,
    sites: Vec<Site>,
}

#[derive(Clone, Copy)]
struct Anchor {
    output: usize,
    extent: usize,
    table: Option<usize>,
    valid: bool,
}

pub(super) fn capture(
    object: &Object<'_>,
    patches: &[Patch],
    locations: &[Location],
) -> Option<Vec<Plan>> {
    let mut anchors = Vec::new();
    anchors.try_reserve_exact(object.sections.len()).ok()?;
    anchors.resize(object.sections.len(), None);
    for (patch, at) in patches.iter().zip(locations) {
        let section = &object.sections[at.section];
        if section.flags & WRITE != 0 || !copy_only(section) {
            continue;
        }
        let output = patch.output.checked_sub(at.offset)?;
        let anchor = anchors[at.section].get_or_insert(Anchor {
            output,
            extent: 0,
            table: None,
            valid: true,
        });
        anchor.valid &= anchor.output == output;
        anchor.extent = anchor.extent.max(at.offset.checked_add(patch.capacity())?);
    }
    let tables = object.relocations.tables();
    for (index, table) in tables.iter().enumerate() {
        if let Some(anchor) = &mut anchors[table.section] {
            anchor.valid &= anchor.table.replace(index).is_none();
        }
    }
    let mut plans = Vec::new();
    let mut remaining = MAX_CODE_BYTES;
    for (section, anchor) in anchors.into_iter().enumerate() {
        let Some(Anchor {
            output,
            extent,
            table: Some(table),
            valid: true,
        }) = anchor
        else {
            continue;
        };
        let len = object.sections[section].data.len();
        let extent = extent.max(len);
        if extent > remaining || plans.len() == MAX_PLANS {
            continue;
        }
        let table = &tables[table];
        if let Some(targets) = targets(table, len) {
            plans.try_reserve(1).ok()?;
            plans.push(Plan {
                section,
                output,
                len,
                extent,
                targets: Targets::Recorded(targets),
                table_digest: *blake3::hash(table.encoded_bytes()).as_bytes(),
            });
            remaining -= extent;
        }
    }
    Some(plans)
}

fn targets(table: &RelocationTable<'_>, len: usize) -> Option<Vec<Target>> {
    let count = table.iter().size_hint().0;
    if count > MAX_WRITES {
        return None;
    }
    let capacity = count.min(MAX_TARGETS);
    let mut orders = HashMap::new();
    let mut targets = Vec::new();
    let mut offsets = Vec::new();
    orders.try_reserve(capacity).ok()?;
    targets.try_reserve_exact(capacity).ok()?;
    offsets.try_reserve_exact(count).ok()?;
    for relocation in table.iter().filter(|relocation| relocation.kind != 0) {
        let offset = write_offset(&relocation, len)?;
        offsets.push(offset);
        if let Entry::Vacant(entry) = orders.entry((relocation.symbol, relocation.kind)) {
            let order = targets.len();
            if order == capacity {
                return None;
            }
            entry.insert(order);
            targets.push(Target {
                symbol: relocation.symbol,
                kind: relocation.kind,
                order,
                offset,
                addend: relocation.addend,
            });
        }
    }
    offsets.sort_unstable();
    if targets.is_empty() || offsets.windows(2).any(|pair| pair[0] + 4 > pair[1]) {
        return None;
    }
    targets.sort_unstable_by_key(Target::key);
    Some(targets)
}

fn write_offset(relocation: &Relocation, len: usize) -> Option<usize> {
    if !matches!(
        relocation.kind,
        2 | 4 | GOTPCREL | GOTPCRELX | REX_GOTPCRELX
    ) {
        return None;
    }
    let offset = usize::try_from(relocation.offset).ok()?;
    (offset.checked_add(4)? <= len).then_some(offset)
}

impl Plan {
    pub(super) fn area(&self) -> Option<Range<usize>> {
        Some(self.output..self.output.checked_add(self.extent)?)
    }

    fn update(
        &self,
        table: &RelocationTable<'_>,
        data: &[u8],
        proof_bytes: &[u8],
        budget: &VerificationBudget,
    ) -> Option<Update> {
        let count = table.iter().size_hint().0;
        if count > MAX_WRITES || data.len() > self.extent {
            return None;
        }
        let mut next_order = 0;
        let targets = self.targets.load(proof_bytes, self.len)?;
        let mut sites = Vec::new();
        let writes = table
            .iter()
            .filter(|relocation| relocation.kind != 0)
            .count();
        budget.reserve_repair(
            writes
                .checked_mul(size_of::<Site>())?
                .checked_add(data.len())?,
        )?;
        sites.try_reserve_exact(writes).ok()?;
        for relocation in table.iter().filter(|relocation| relocation.kind != 0) {
            let offset = write_offset(&relocation, data.len())?;
            let key = (relocation.symbol, relocation.kind);
            let target = targets.find(key)?;
            if target.order >= next_order {
                if target.order != next_order {
                    return None;
                }
                next_order += 1;
            }
            sites.push(Site {
                offset,
                addend: relocation.addend,
                old_offset: target.offset,
                old_addend: target.addend,
            });
        }
        if next_order != targets.len() {
            return None;
        }
        sites.sort_unstable_by_key(|site| site.offset);
        if sites
            .windows(2)
            .any(|pair| pair[0].offset + 4 > pair[1].offset)
        {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(data.len()).ok()?;
        bytes.extend_from_slice(data);
        Some(Update {
            output: self.output,
            extent: self.extent,
            bytes,
            sites,
        })
    }
}

pub(super) fn updates(
    object: &Object<'_>,
    plans: &[Plan],
    proof_bytes: &[u8],
    budget: &VerificationBudget,
) -> Option<Vec<Update>> {
    let mut updates = Vec::new();
    let mut matched = 0;
    if !plans.is_empty() {
        for table in object.relocations.tables() {
            if let Ok(index) = plans.binary_search_by_key(&table.section, |plan| plan.section) {
                matched += 1;
                if matched > plans.len() {
                    return None;
                }
                let plan = &plans[index];
                if blake3::hash(table.encoded_bytes()).as_bytes() != &plan.table_digest {
                    let data = object.sections.get(table.section)?.data;
                    if updates.len() == updates.capacity() {
                        let growth = updates.capacity().max(4).min(plans.len() - updates.len());
                        budget.reserve_repair(growth.checked_mul(size_of::<Update>())?)?;
                        updates.try_reserve_exact(growth).ok()?;
                    }
                    updates.push(plan.update(table, data, proof_bytes, budget)?);
                }
            }
        }
    }
    (matched == plans.len()).then_some(updates)
}

impl Update {
    pub(super) fn original_words(&self) -> impl Iterator<Item = Option<usize>> + '_ {
        self.sites
            .iter()
            .map(|site| self.output.checked_add(site.old_offset))
    }

    pub(super) fn apply(mut self, image: &mut [u8]) -> Option<()> {
        let end = self.output.checked_add(self.extent)?;
        let previous = image.get_mut(self.output..end)?;
        for site in self.sites {
            let old = u32_at(previous, site.old_offset).ok()? as i32 as i64;
            let displacement = old
                .wrapping_add(site.addend)
                .wrapping_sub(site.old_addend)
                .wrapping_add(site.old_offset as i64)
                .wrapping_sub(site.offset as i64);
            let value = i32::try_from(displacement).ok()?.to_le_bytes();
            self.bytes[site.offset..site.offset + 4].copy_from_slice(&value);
        }
        previous[..self.bytes.len()].copy_from_slice(&self.bytes);
        previous[self.bytes.len()..].fill(0);
        Some(())
    }
}

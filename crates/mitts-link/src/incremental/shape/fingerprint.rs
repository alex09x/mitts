/*
 * Mitts Link — Match section and relocation topology across rebuilds
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{hash_map::Entry, HashMap};
use std::ops::Range;

use crate::incremental::dead;
use crate::incremental::names::{llvm_name, private_symbol, renamable_section, MAX_SUFFIXES};
use crate::incremental::repair::Plan;
use crate::incremental::symbol_motion::{eligible, SymbolMotion};
use crate::incremental::{DeadSection, Patch};
use crate::object::{Object, PROOF_NAME_BYTES};

use super::{hash::BufferedHash, padding, Location};

struct Edits<'a, Order> {
    locations: &'a [Location],
    patches: &'a [Patch],
    order: Order,
}

impl<'a, Order: Fn(usize) -> usize> Edits<'a, Order> {
    fn location(&self, index: usize) -> Location {
        self.locations[(self.order)(index)]
    }

    fn iter(
        &self,
        range: Range<usize>,
    ) -> impl DoubleEndedIterator<Item = (Location, &'a Patch)> + '_ {
        range.map(|index| {
            let index = (self.order)(index);
            (self.locations[index], &self.patches[index])
        })
    }
}

#[derive(Clone, Copy)]
pub(in crate::incremental) struct ShapeRules<'a> {
    pub dead: &'a [DeadSection],
    pub protected: &'a [u64],
    pub motions: &'a [SymbolMotion],
    pub keep_rustc: bool,
}

pub(super) fn fingerprint(
    object: &Object<'_>,
    patches: &[Patch],
    locations: &[Location],
    repairs: &[Plan],
    rules: ShapeRules<'_>,
) -> Option<([u8; 32], Vec<u64>, bool)> {
    if patches.len() != locations.len()
        || rules
            .dead
            .last()
            .is_some_and(|entry| entry.section >= object.sections.len())
    {
        return None;
    }
    if locations.is_sorted() {
        return fingerprint_ordered(
            object,
            Edits {
                locations,
                patches,
                order: |index| index,
            },
            repairs,
            rules,
        );
    }
    let mut order = Vec::new();
    order.try_reserve_exact(locations.len()).ok()?;
    order.extend(0..locations.len());
    order.sort_unstable_by_key(|&index| locations[index]);
    fingerprint_ordered(
        object,
        Edits {
            locations,
            patches,
            order: |index| order[index],
        },
        repairs,
        rules,
    )
}

fn fingerprint_ordered(
    object: &Object<'_>,
    edits: Edits<'_, impl Fn(usize) -> usize>,
    repairs: &[Plan],
    rules: ShapeRules<'_>,
) -> Option<([u8; 32], Vec<u64>, bool)> {
    let ShapeRules {
        dead: dead_sections,
        protected,
        motions,
        keep_rustc,
    } = rules;
    let count = edits.locations.len();
    let mut cursor = 0;
    let mut shape = Fingerprint::new(protected);
    let mut slots = Vec::new();
    let mut resized = false;
    shape.number(object.sections.len() as u64);
    for (sid, section) in object.sections.iter().enumerate() {
        let dead = dead::find(dead_sections, sid);
        let discarded = dead.is_some();
        if dead.is_some_and(|entry| !dead::can_ignore(section) || section.size < entry.minimum) {
            return None;
        }
        let metadata = keep_rustc && section.rust_metadata();
        let included = section.allocated() || metadata;
        shape.hasher.update(&[u8::from(included)]);
        if !included {
            continue;
        }
        if metadata && !object.valid_rust_metadata(sid) {
            return None;
        }
        shape.name(section.name, renamable_section(section))?;
        shape.number(u64::from(section.kind));
        shape.number(section.flags);
        shape.number(section.align);
        let first = cursor;
        while cursor < count && edits.location(cursor).section <= sid {
            cursor += 1;
        }
        if first < cursor && edits.location(first).section != sid {
            return None;
        }
        let slot = padding::slot(section, edits.iter(first..cursor))?;
        shape.number(if discarded {
            0
        } else {
            slot.map_or(section.size, |slot| slot.capacity)
        });
        shape.number(section.entsize);
        shape.number(section.link as u64);
        shape.number(section.info as u64);
        shape.number(if discarded {
            0
        } else {
            slot.map_or(section.data.len() as u64, |slot| slot.capacity)
        });
        if discarded {
            if first != cursor {
                return None;
            }
            continue;
        }
        if let Some(slot) = slot {
            if slots.is_empty() {
                slots.try_reserve_exact(object.sections.len()).ok()?;
                slots.resize(object.sections.len(), None);
            }
            slots[sid] = Some(slot);
            resized |= slot.resized;
        }
        if let Ok(index) = repairs.binary_search_by_key(&sid, |plan| plan.section) {
            let plan = &repairs[index];
            if slot.is_some_and(|slot| slot.capacity != plan.extent as u64)
                || slot.is_none() && plan.len != section.data.len()
            {
                return None;
            }
            continue;
        }
        let mut start = 0;
        for (at, patch) in edits.iter(first..cursor) {
            shape.hasher.update(section.data.get(start..at.offset)?);
            start = if patch.padding.capacity == 0 {
                at.offset.checked_add(patch.len)?
            } else {
                section.data.len()
            };
        }
        shape.hasher.update(section.data.get(start..)?);
    }
    if cursor != count {
        return None;
    }
    padding::validate_frame_lengths(object, edits.iter(0..count), &slots, dead_sections)?;

    shape.number(object.symbols.len() as u64);
    let mut moving = motions.iter().peekable();
    for (index, symbol) in object.symbols.iter().enumerate() {
        let section = usize::from(symbol.section);
        shape.name(symbol.name, private_symbol(symbol))?;
        shape
            .hasher
            .update(&[symbol.binding, symbol.visibility, symbol.kind]);
        shape.number(u64::from(symbol.section));
        if let Some(motion) = moving.next_if(|motion| motion.symbol == index) {
            let slot = slots.get(section).copied().flatten()?;
            if motion.section != section
                || motion.value >= slot.capacity
                || !eligible(symbol, &object.sections[section])
            {
                return None;
            }
            // A captured relocation set handles this value. Keep the
            // name, binding and section in the ordinary proof above.
            shape.number(motion.value);
            continue;
        }
        shape.number(symbol.value);
        let slot = if dead::find(dead_sections, section).is_some() {
            Some(padding::Slot {
                capacity: 0,
                resized: false,
            })
        } else {
            slots.get(section).copied().flatten()
        };
        if let Some(slot) = slot {
            let (whole_section, size) =
                padding::symbol_size(symbol, &object.sections[section], slot)?;
            shape.number(u64::from(whole_section));
            shape.number(size);
        } else {
            shape.number(symbol.size);
        }
    }
    if moving.next().is_some() {
        return None;
    }
    shape.number(object.relocations.tables().len() as u64);
    for table in object.relocations.tables() {
        shape.number(table.section as u64);
        if dead::find(dead_sections, table.section).is_some() {
            let targets = dead::targets(table)?;
            shape.number(targets.len() as u64);
            for (symbol, kind) in targets {
                shape.number(symbol as u64);
                shape.number(u64::from(kind));
            }
            continue;
        }
        if repairs
            .binary_search_by_key(&table.section, |plan| plan.section)
            .is_ok()
        {
            // The replay plan validates the target set and its first-use order.
            continue;
        }
        shape.number(table.iter().size_hint().0 as u64);
        for reloc in table.iter() {
            shape.number(reloc.offset);
            shape.number(u64::from(reloc.kind));
            shape.number(reloc.symbol as u64);
            shape.hasher.update(&reloc.addend.to_le_bytes());
        }
    }
    shape.number(object.groups.len() as u64);
    for group in &object.groups {
        shape.hasher.update(&[u8::from(group.signature.is_some())]);
        if let Some(signature) = group.signature {
            shape.name(signature, false)?;
        }
        shape.number(group.members.len() as u64);
        for &member in &group.members {
            shape.number(member as u64);
        }
    }
    Some((shape.hasher.finish(), shape.suffixes, resized))
}

struct Fingerprint<'a> {
    hasher: BufferedHash,
    protected: &'a [u64],
    aliases: HashMap<u64, usize>,
    suffixes: Vec<u64>,
    remaining_names: usize,
}

impl<'a> Fingerprint<'a> {
    fn new(protected: &'a [u64]) -> Self {
        Self {
            hasher: BufferedHash::new(),
            protected,
            aliases: HashMap::new(),
            suffixes: Vec::new(),
            remaining_names: PROOF_NAME_BYTES,
        }
    }

    fn name(&mut self, name: &[u8], allow_rename: bool) -> Option<()> {
        self.remaining_names = self
            .remaining_names
            .checked_sub(name.len().checked_add(1)?)?;
        if allow_rename {
            if let Some((base, suffix)) = llvm_name(name) {
                if self.protected.binary_search(&suffix).is_err() {
                    let id = match self.aliases.entry(suffix) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            let id = self.suffixes.len();
                            if id == MAX_SUFFIXES {
                                return None;
                            }
                            self.suffixes.push(suffix);
                            entry.insert(id);
                            id
                        }
                    };
                    self.hasher.update(&[1]);
                    self.field(base);
                    self.number(id as u64);
                    return Some(());
                }
            }
        }
        self.hasher.update(&[0]);
        self.field(name);
        Some(())
    }

    fn number(&mut self, value: u64) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn field(&mut self, bytes: &[u8]) {
        self.number(bytes.len() as u64);
        self.hasher.update(bytes);
    }
}

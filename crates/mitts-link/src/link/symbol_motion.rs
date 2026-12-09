/*
 * Mitts Link — Capture live relocations to labels in reserved string sections
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{hash_map::Entry, BTreeMap, HashMap, HashSet};
use std::ops::Range;

use super::{relocation_width, LinkTarget, Relocations};
use crate::image::Image;
use crate::incremental::symbol_motion::{
    eligible, SymbolMotion, SymbolWrite, MAX_MOVING_SYMBOLS, MAX_MOVING_WRITES,
};
use crate::incremental::Patch;
use crate::pie::Pie;

struct Candidate {
    motion: SymbolMotion,
    sources: Vec<((usize, usize), Range<u64>)>,
}

impl Relocations<'_, '_> {
    pub(super) fn capture_symbol_motion(
        &self,
        image: &Image,
        standalone: &[Option<usize>],
        patches: &[Vec<Patch>],
        dynamic: bool,
        fixed_symbols: impl Iterator<Item = (usize, usize)>,
    ) -> Option<Vec<SymbolMotion>> {
        let objects = self.symbols.objects;
        let fixed_symbols: HashSet<_> = fixed_symbols.collect();
        let mut candidates = HashMap::new();
        for (object, (input, file)) in objects.iter().zip(standalone).enumerate() {
            let Some(file) = *file else { continue };
            let padded: HashSet<_> = patches[file]
                .iter()
                .filter(|patch| patch.padding.capacity != 0)
                .map(|patch| (patch.output, patch.len as u64))
                .collect();
            if padded.is_empty() {
                continue;
            }
            let mut relocated = vec![false; input.sections.len()];
            for table in input.relocations.tables() {
                relocated[table.section] = true;
            }
            for (index, symbol) in input.symbols.iter().enumerate() {
                let section = usize::from(symbol.section);
                let Some(data) = input.sections.get(section) else {
                    continue;
                };
                let Some(output) = image.sections[object][section].and_then(|place| place.offset)
                else {
                    continue;
                };
                if !eligible(symbol, data)
                    || fixed_symbols.contains(&(object, index))
                    || !padded.contains(&(output, data.size))
                    || relocated[section]
                {
                    continue;
                }
                if candidates.len() == MAX_MOVING_SYMBOLS {
                    return None;
                }
                candidates.insert(
                    (object, index),
                    Candidate {
                        motion: SymbolMotion {
                            file,
                            symbol: index,
                            section,
                            value: symbol.value,
                            writes: Vec::new(),
                        },
                        sources: Vec::new(),
                    },
                );
            }
        }
        if candidates.is_empty() {
            return None;
        }

        let mut count = 0;
        for (oid, object) in objects.iter().enumerate() {
            for table in object.relocations.tables() {
                let Some(live) = self.section(oid, table.section) else {
                    continue;
                };
                for relocation in table.iter() {
                    if relocation.kind == 0 || !live.keeps(relocation.offset) {
                        continue;
                    }
                    let Some(target) = self.symbols.definition(oid, relocation.symbol) else {
                        continue;
                    };
                    let Entry::Occupied(mut candidate) = candidates.entry(target) else {
                        continue;
                    };
                    let source = &object.sections[table.section];
                    if count == MAX_MOVING_WRITES
                        || !matches!(relocation.kind, 1 | 2)
                        || source.name == b".eh_frame"
                        || self
                            .symbols
                            .target_for(oid, relocation.symbol, relocation.kind, relocation.section)
                            .ok()?
                            != LinkTarget::Defined(target.0, target.1)
                    {
                        count -= candidate.remove().motion.writes.len();
                        continue;
                    }
                    let placement = image.sections[oid][table.section]?;
                    let offset = placement
                        .offset?
                        .checked_add(usize::try_from(relocation.offset).ok()?)?;
                    let width = relocation_width(relocation.kind).ok()? as u64;
                    let write = match (relocation.kind, dynamic) {
                        (2, _) => SymbolWrite::Pc32(offset),
                        (1, false) => SymbolWrite::Absolute(offset),
                        // The loader entry's address equals the file offset in
                        // Mitts PIEs. Resolve the addend after the table is sorted.
                        (1, true) if placement.address + relocation.offset == offset as u64 => {
                            SymbolWrite::Relative {
                                word: offset,
                                addend: 0,
                            }
                        }
                        _ => return None,
                    };
                    count += 1;
                    let candidate = candidate.get_mut();
                    candidate.motion.writes.push(write);
                    candidate.sources.push((
                        (oid, table.section),
                        relocation.offset..relocation.offset.checked_add(width)?,
                    ));
                }
            }
        }
        let mut sources = BTreeMap::<(usize, usize), Vec<Range<u64>>>::new();
        let mut motions = Vec::with_capacity(candidates.len());
        for candidate in candidates.into_values() {
            for (section, range) in candidate.sources {
                sources.entry(section).or_default().push(range);
            }
            motions.push(candidate.motion);
        }
        self.verify_symbol_writes(sources, count)?;
        motions.sort_unstable_by_key(|motion| (motion.file, motion.symbol));
        Some(motions)
    }

    fn verify_symbol_writes(
        &self,
        mut sources: BTreeMap<(usize, usize), Vec<Range<u64>>>,
        expected: usize,
    ) -> Option<()> {
        let mut seen = 0;
        for ranges in sources.values_mut() {
            ranges.sort_unstable_by_key(|range| range.start);
            if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
                return None;
            }
        }
        for (object, input) in self.symbols.objects.iter().enumerate() {
            if sources
                .range((object, 0)..=(object, usize::MAX))
                .next()
                .is_none()
            {
                continue;
            }
            for table in input.relocations.tables() {
                let Some(ranges) = sources.get(&(object, table.section)) else {
                    continue;
                };
                let live = self.section(object, table.section)?;
                for relocation in table
                    .iter()
                    .filter(|relocation| relocation.kind != 0 && live.keeps(relocation.offset))
                {
                    let width = relocation_width(relocation.kind).ok()? as u64;
                    let start = relocation.offset;
                    let end = start.checked_add(width)?;
                    let pos = ranges.partition_point(|range| range.end <= start);
                    if let Some(range) = ranges.get(pos).filter(|range| range.start < end) {
                        if range.start != start || range.end != end {
                            return None;
                        }
                        seen += 1;
                    }
                }
            }
        }
        (seen == expected).then_some(())
    }
}

pub(super) fn bind_symbol_writes(
    motions: &mut [SymbolMotion],
    pie: Option<&Pie<'_>>,
) -> Option<()> {
    for motion in motions {
        for write in &mut motion.writes {
            if let SymbolWrite::Relative { word, addend } = write {
                *addend = pie?.relative_addend_offset(*word as u64)?;
            }
        }
    }
    Some(())
}

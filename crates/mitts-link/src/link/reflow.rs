/*
 * Mitts Link — Record the PC-relative references to a movable section
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{relocation_section, relocation_width, LinkTarget, Relocations};
use crate::image::Image;
use crate::incremental::copy_only;
use crate::object::Object;

const MAX_REFERENCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REFERENCES: usize = MAX_REFERENCE_BYTES / (size_of::<Reference>() + size_of::<usize>());

struct Reference {
    source: (usize, usize),
    offset: u64,
    output: usize,
    seen: bool,
}

impl Relocations<'_, '_> {
    pub(super) fn reflow_references(
        &self,
        image: &Image,
        standalone: &[Option<usize>],
    ) -> Option<Vec<usize>> {
        let wanted = image.reflow?;
        let objects = self.symbols.objects;
        let mut references = Vec::new();
        for (oid, object) in objects.iter().enumerate() {
            for table in object.relocations.tables() {
                let Some(live) =
                    relocation_section(self.live, self.unwind, oid, object, table.section)
                else {
                    continue;
                };
                for relocation in table.iter() {
                    if relocation.kind == 0 || !live.keeps(relocation.offset) {
                        continue;
                    }
                    let Some((target_object, target_symbol)) =
                        self.symbols.definition(oid, relocation.symbol)
                    else {
                        continue;
                    };
                    if target_object != wanted.object
                        || usize::from(objects[target_object].symbols[target_symbol].section)
                            != wanted.moved
                    {
                        continue;
                    }
                    if !matches!(relocation.kind, 2 | 4)
                        || standalone[oid].is_none()
                        || !copy_only(&object.sections[table.section])
                        || self
                            .symbols
                            .target_for(oid, relocation.symbol, relocation.kind, relocation.section)
                            .ok()?
                            != LinkTarget::Defined(target_object, target_symbol)
                    {
                        return None;
                    }
                    let placement = image.sections[oid][table.section]?;
                    // Input-backed bytes must bracket the write.
                    if relocation.offset == 0 || relocation.offset.checked_add(4)? >= placement.size
                    {
                        return None;
                    }
                    let offset = placement
                        .offset?
                        .checked_add(usize::try_from(relocation.offset).ok()?)?;
                    if references.len() == MAX_REFERENCES {
                        return None;
                    }
                    if references.len() == references.capacity() {
                        let growth = references
                            .len()
                            .max(64)
                            .min(MAX_REFERENCES - references.len());
                        references.try_reserve_exact(growth).ok()?;
                    }
                    references.push(Reference {
                        source: (oid, table.section),
                        offset: relocation.offset,
                        output: offset,
                        seen: false,
                    });
                }
            }
        }
        verify_references(objects, &mut references)?;
        let mut offsets = Vec::new();
        offsets.try_reserve_exact(references.len()).ok()?;
        offsets.extend(references.into_iter().map(|reference| reference.output));
        offsets.sort_unstable();
        Some(offsets)
    }
}

fn verify_references(objects: &[Object<'_>], references: &mut [Reference]) -> Option<()> {
    references.sort_unstable_by_key(|reference| (reference.source, reference.offset));
    if references
        .windows(2)
        .any(|pair| pair[0].source == pair[1].source && pair[0].offset + 4 >= pair[1].offset)
    {
        return None;
    }
    for group in references.chunk_by_mut(|a, b| a.source.0 == b.source.0) {
        for table in objects[group[0].source.0].relocations.tables() {
            let first = group.partition_point(|reference| reference.source.1 < table.section);
            let last = group.partition_point(|reference| reference.source.1 <= table.section);
            if first == last {
                continue;
            }
            let sites = &mut group[first..last];
            for relocation in table.iter().filter(|relocation| relocation.kind != 0) {
                let width = relocation_width(relocation.kind).ok()? as u64;
                let end = relocation.offset.checked_add(width)?;
                let index =
                    sites.partition_point(|reference| reference.offset + 4 < relocation.offset);
                if let Some(reference) = sites
                    .get_mut(index)
                    .filter(|reference| reference.offset <= end)
                {
                    if reference.offset != relocation.offset || width != 4 || reference.seen {
                        return None;
                    }
                    reference.seen = true;
                }
            }
        }
    }
    references
        .iter()
        .all(|reference| reference.seen)
        .then_some(())
}

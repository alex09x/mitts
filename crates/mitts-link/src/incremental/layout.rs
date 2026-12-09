/*
 * Mitts Link — Output ranges that can reuse the previous link layout
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeSet;
use std::mem::size_of;
use std::ops::Range;

use crate::image::{Image, PaddedSection, PaddingBounds, ReflowCandidate};
use crate::imports::Exports;
use crate::input::{InputPlan, Inputs};
use crate::link::relocation_width;
use crate::object::{nonoverlapping_section_ranges, Object, Section, EXEC, PROGBITS};
use crate::unwind::{FrameCode, Unwind};

use super::{dead, DeadSection, Window};

#[derive(Clone, Copy)]
pub struct Patch {
    pub source: usize,
    pub output: usize,
    pub len: usize,
    pub(crate) padding: PaddingBounds,
    pub(super) fde_code_section: Option<FrameCode>,
}

impl Patch {
    pub(super) fn capacity(&self) -> usize {
        if self.padding.capacity == 0 {
            self.len
        } else {
            self.padding.capacity as usize
        }
    }
}

const MAX_LAYOUT_METADATA_BYTES: usize = 32 * 1024 * 1024;

pub struct Recording<'a> {
    pub had_unwind: bool,
    pub unwind: Option<&'a Unwind>,
    pub reflow_references: Option<Vec<usize>>,
    pub dead_sections: &'a [Vec<DeadSection>],
}

pub fn collect(
    plan: &InputPlan,
    inputs: &Inputs<'_>,
    image: &Image,
    exports: &Exports,
    recording: Recording<'_>,
    strict_symbols: impl Iterator<Item = (usize, usize)>,
) -> Option<(Vec<Vec<Patch>>, Option<Window>)> {
    let Recording {
        had_unwind,
        unwind,
        mut reflow_references,
        dead_sections,
    } = recording;
    if plan.files.iter().any(|file| !file.recording_valid()) {
        return None;
    }
    let mut budget = MAX_LAYOUT_METADATA_BYTES
        .checked_sub(plan.files.len().checked_mul(size_of::<Vec<Patch>>())?)?;
    let mut patches = Vec::new();
    patches.try_reserve_exact(plan.files.len()).ok()?;
    patches.resize_with(plan.files.len(), Vec::new);
    let strict_minimums = strict_symbols
        .map(|(object, symbol)| {
            let symbol = &inputs.objects[object].symbols[symbol];
            let minimum = u32::try_from(symbol.value.checked_add(1)?).ok()?;
            Some((object, usize::from(symbol.section), minimum))
        })
        .collect::<Option<Vec<_>>>()?;
    let exported_sections = if image.padded_sections.is_empty() {
        BTreeSet::new()
    } else {
        exports
            .targets
            .iter()
            .map(|&(object, symbol)| {
                (
                    object,
                    usize::from(inputs.objects[object].symbols[symbol].section),
                )
            })
            .collect::<BTreeSet<_>>()
    };
    let candidate = image.reflow.filter(|candidate| {
        reflow_references.is_some()
            && !exports.targets.iter().any(|&(object, symbol)| {
                if object != candidate.object {
                    return false;
                }
                let section = usize::from(inputs.objects[object].symbols[symbol].section);
                section == candidate.elastic || section == candidate.moved
            })
            && !strict_minimums.iter().any(|&(object, section, _)| {
                object == candidate.object && section == candidate.moved
            })
    });
    let mut window = None;
    for (index, (object, source)) in inputs.objects.iter().zip(&inputs.standalone).enumerate() {
        let Some(file) = *source else { continue };
        let Some(data) = plan.files[file].snapshot() else {
            continue;
        };
        // Account for the source ranges, relocation lists and resulting patches before
        // building these optional vectors. Relocation lists grow geometrically.
        let section_bytes = object.sections.len().checked_mul(
            size_of::<Vec<Range<usize>>>() + 8 * size_of::<Range<usize>>() + size_of::<Patch>(),
        )?;
        let relocation_bytes = object
            .relocations
            .len()
            .checked_mul(2 * size_of::<Range<usize>>() + size_of::<Patch>())?;
        budget = budget.checked_sub(section_bytes.checked_add(relocation_bytes)?)?;
        let Some(ranges) = nonoverlapping_section_ranges(data) else {
            continue;
        };
        let first = image
            .padded_sections
            .partition_point(|slot| slot.object < index);
        let last = image
            .padded_sections
            .partition_point(|slot| slot.object <= index);
        let mut reflow = candidate.filter(|candidate| candidate.object == index);
        let make_patches = |reflow| {
            patch_object(
                object,
                &ranges,
                &image.sections[index],
                &image.padded_sections[first..last],
                |section, mut bounds| {
                    if exported_sections.contains(&(index, section)) {
                        return None;
                    }
                    for &(object, target, minimum) in &strict_minimums {
                        if object == index && target == section {
                            bounds.minimum = bounds.minimum.max(minimum);
                        }
                    }
                    Some(bounds)
                },
                had_unwind,
                reflow,
            )
        };
        let mut object_patches = reflow
            .and_then(|window| {
                let elastic = image.sections[index][window.elastic]?.offset?;
                let patches = make_patches(Some(window))?;
                patches
                    .patches
                    .iter()
                    .any(|patch| patch.output == elastic && patch.padding.capacity != 0)
                    .then_some(patches)
            })
            .unwrap_or_else(|| {
                reflow = None;
                make_patches(None).unwrap_or_default()
            });
        let dead = dead_sections
            .get(file)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(unwind) =
            unwind.filter(|_| !object_patches.padded_code.is_empty() || !dead.is_empty())
        {
            unwind.visit_patchable_frames(
                index,
                &object_patches.padded_code,
                |section| dead::find(dead, section).is_some(),
                |frame| {
                    let output = image.sections[index][frame.section]?.offset?;
                    let input = &ranges[frame.section];
                    if frame.range.end > input.len() {
                        return None;
                    }
                    let patches = &mut object_patches.patches;
                    if patches.len() == patches.capacity() {
                        let growth = patches.capacity().max(16).min(budget / size_of::<Patch>());
                        if growth == 0 {
                            return None;
                        }
                        budget -= growth * size_of::<Patch>();
                        patches.try_reserve_exact(growth).ok()?;
                    }
                    patches.push(Patch {
                        source: input.start.checked_add(frame.range.start)?,
                        output: output.checked_add(frame.range.start)?,
                        len: frame.range.len(),
                        padding: PaddingBounds::default(),
                        fde_code_section: frame.code_section,
                    });
                    Some(())
                },
            )?;
        }
        object_patches
            .patches
            .sort_unstable_by_key(|patch| (patch.source, patch.len != 0));
        if let Some(reflow) = reflow {
            let elastic = image.sections[index][reflow.elastic]?.offset?;
            let moved = image.sections[index][reflow.moved]?;
            let patch = object_patches
                .patches
                .iter()
                .position(|patch| patch.output == elastic && patch.padding.capacity != 0)?;
            window = Some(Window {
                file,
                patch,
                moved: moved.offset?,
                moved_len: usize::try_from(moved.size).ok()?,
                moved_align: usize::try_from(object.sections[reflow.moved].align).ok()?,
                anchor: reflow.anchor,
                anchor_align: reflow.anchor_align,
                references: reflow_references.take()?,
            });
        }
        patches[file] = object_patches.patches;
    }
    Some((patches, window))
}

#[derive(Default)]
struct ObjectPatches {
    patches: Vec<Patch>,
    padded_code: Vec<usize>,
}

fn patch_object(
    object: &Object<'_>,
    ranges: &[Range<usize>],
    places: &[Option<crate::image::Placement>],
    padding: &[PaddedSection],
    resize_bounds: impl Fn(usize, PaddingBounds) -> Option<PaddingBounds>,
    had_unwind: bool,
    reflow: Option<ReflowCandidate>,
) -> Option<ObjectPatches> {
    let mut touched = Vec::new();
    touched.try_reserve_exact(object.sections.len()).ok()?;
    touched.resize_with(object.sections.len(), Vec::new);
    for table in object.relocations.tables() {
        if !copy_only(&object.sections[table.section]) {
            continue;
        }
        let writes = &mut touched[table.section];
        for relocation in table.iter().filter(|relocation| relocation.kind != 0) {
            let width = relocation_width(relocation.kind).ok()?;
            let start = usize::try_from(relocation.offset).ok()?;
            writes.try_reserve(1).ok()?;
            writes.push(start..start.checked_add(width)?);
        }
    }

    let mut patches = Vec::new();
    let mut padded_code = Vec::new();
    patches
        .try_reserve_exact(
            object
                .sections
                .len()
                .checked_add(object.relocations.len())?,
        )
        .ok()?;
    let mut padding = padding.iter().peekable();
    for (sid, section) in object.sections.iter().enumerate() {
        let natural = padding
            .next_if(|slot| slot.section == sid)
            .map(|slot| slot.bounds);
        if reflow.is_some_and(|window| window.moved == sid) {
            // The second section's bytes move as a unit. Keep them in the
            // input proof instead of recording a copy at the old address.
            continue;
        }
        let bounds = reflow
            .filter(|window| window.elastic == sid)
            .map(|window| window.bounds)
            .or(natural)
            .and_then(|bounds| resize_bounds(sid, bounds));
        let Some(place) = places[sid] else { continue };
        if !copy_only(section) && !section.rust_metadata() {
            continue;
        }
        let Some(output) = place.offset else { continue };
        let source = &ranges[sid];
        if source.len() != usize::try_from(place.size).ok()? {
            return None;
        }
        let writes = &mut touched[sid];
        writes.sort_unstable_by_key(|write| write.start);
        let mut start = 0;
        for write in writes.iter() {
            if write.end > source.len() {
                return None;
            }
            if start < write.start {
                patches.push(Patch {
                    source: source.start + start,
                    output: output + start,
                    len: write.start - start,
                    padding: PaddingBounds::default(),
                    fde_code_section: None,
                });
            }
            start = start.max(write.end);
        }
        if start < source.len() || bounds.is_some() && !writes.is_empty() {
            let padding = bounds.and_then(|bounds| {
                tail_padding(
                    bounds,
                    start,
                    source.len(),
                    had_unwind && section.flags & EXEC != 0,
                )
            });
            if padding.is_some() && section.flags & EXEC != 0 {
                padded_code.try_reserve(1).ok()?;
                padded_code.push(sid);
            }
            if start < source.len() || padding.is_some() {
                patches.push(Patch {
                    source: source.start + start,
                    output: output + start,
                    len: source.len() - start,
                    padding: padding.unwrap_or_default(),
                    fde_code_section: None,
                });
            }
        }
    }
    Some(ObjectPatches {
        patches,
        padded_code,
    })
}

fn tail_padding(
    bounds: PaddingBounds,
    start: usize,
    len: usize,
    grow_only: bool,
) -> Option<PaddingBounds> {
    let start = u32::try_from(start).ok()?;
    let len = u32::try_from(len).ok()?;
    // Saved unwind ranges can extend to the original end of a code section.
    let minimum = if grow_only { len } else { bounds.minimum };
    let minimum = minimum.saturating_sub(start);
    let capacity = bounds.capacity.checked_sub(start)?;
    (minimum < capacity).then_some(PaddingBounds { minimum, capacity })
}

pub(crate) fn copy_only(section: &Section<'_>) -> bool {
    section.allocated()
        && section.kind == PROGBITS
        && !section.thread_local()
        && [
            b".text".as_slice(),
            b".rodata",
            b".data",
            b".gcc_except_table",
        ]
        .iter()
        .any(|name| {
            section.name == *name
                || section
                    .name
                    .strip_prefix(*name)
                    .is_some_and(|suffix| suffix.starts_with(b"."))
        })
}

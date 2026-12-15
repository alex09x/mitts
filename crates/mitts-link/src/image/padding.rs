/*
 * Mitts Link — Naturally aligned section padding
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{align, place_section, Placement, MAX_IMAGE_SIZE};
use crate::bytes::Result;
use crate::elf::ElfHeader;
use crate::gc::LiveSections;
use crate::object::{Object, Section, EXEC, PROGBITS, WRITE};

const MAX_MOVABLE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct PlacementOptions<'a> {
    pub(crate) bounds: Option<&'a crate::input::bounds::Bounds>,
    pub(crate) header: ElfHeader,
    pub(crate) fix_a53_843419: bool,
    pub(crate) live: Option<&'a LiveSections>,
    pub(crate) record_standalone: Option<&'a [Option<usize>]>,
    pub(crate) reserve_standalone: Option<&'a [Option<usize>]>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PaddingBounds {
    pub(crate) minimum: u32,
    pub(crate) capacity: u32,
}

impl PaddingBounds {
    pub(crate) fn allows(self, len: usize) -> bool {
        self.capacity != 0 && (self.minimum as usize..=self.capacity as usize).contains(&len)
    }
}

pub(crate) struct PaddedSection {
    pub(crate) object: usize,
    pub(crate) section: usize,
    pub(crate) bounds: PaddingBounds,
}

#[derive(Clone, Copy)]
pub(crate) struct ReflowCandidate {
    pub(crate) object: usize,
    pub(crate) elastic: usize,
    pub(crate) moved: usize,
    pub(crate) bounds: PaddingBounds,
    pub(crate) anchor: usize,
    pub(crate) anchor_align: usize,
}

#[derive(Clone, Copy)]
struct Positioned {
    object: usize,
    section: usize,
    place: Placement,
    align: usize,
    unrelocated: bool,
}

#[derive(Default)]
pub(super) struct Padding<'a> {
    previous: Option<Positioned>,
    earlier: Option<Positioned>,
    movable: Vec<Vec<bool>>,
    record_standalone: Option<&'a [Option<usize>]>,
    reserve_standalone: Option<&'a [Option<usize>]>,
    pub(super) sections: Vec<PaddedSection>,
    pub(super) reflow: Option<ReflowCandidate>,
}

impl<'a> Padding<'a> {
    pub(super) fn new(objects: &[Object<'_>], options: PlacementOptions<'a>) -> Self {
        Self {
            movable: options
                .record_standalone
                .and_then(|standalone| movable_sections(objects, standalone))
                .unwrap_or_default(),
            record_standalone: options.record_standalone,
            reserve_standalone: options.reserve_standalone,
            ..Self::default()
        }
    }

    pub(super) fn place(
        &mut self,
        (object, section_id): (usize, usize),
        section: &Section<'_>,
        placement: &mut Option<Placement>,
        base: u64,
        cursor: u64,
        file_backed_readonly: bool,
    ) -> Result<u64> {
        let end = place_section(cursor, base, section, placement)?;
        if !file_backed_readonly {
            return Ok(end);
        }
        let reserved = self
            .reserve_standalone
            .filter(|files| files[object].is_some() && resizable(section))
            .map(|_| slot(section.size))
            .transpose()?;
        if let Some(files) = self.record_standalone {
            let place = placement.expect("section just placed");
            self.placed(
                (object, section_id),
                section,
                place,
                files[object].is_some(),
                reserved,
            );
        }
        let size = reserved.map_or(section.size, |bounds| u64::from(bounds.capacity));
        end.checked_add(size - section.size)
            .filter(|&end| end <= MAX_IMAGE_SIZE)
            .ok_or_else(|| "ELF memory image exceeds 2 GiB".into())
    }

    fn placed(
        &mut self,
        (object, id): (usize, usize),
        section: &Section<'_>,
        place: Placement,
        standalone: bool,
        reserved: Option<PaddingBounds>,
    ) {
        let earlier = self.earlier.take();
        if let Some(previous) = self.previous.take() {
            if let Some(bounds) = between(previous.place, place, section.align) {
                if self.sections.try_reserve(1).is_ok() {
                    self.sections.push(PaddedSection {
                        object: previous.object,
                        section: previous.section,
                        bounds,
                    });
                }
            }
            if let Some(earlier) = earlier {
                if let Some(candidate) = reflow(earlier, previous, place, section.align) {
                    if self.reflow.is_none_or(|old| {
                        candidate.bounds.capacity - candidate.bounds.minimum
                            > old.bounds.capacity - old.bounds.minimum
                    }) {
                        self.reflow = Some(candidate);
                    }
                }
            }
            self.earlier = Some(previous);
        }
        if let Some(bounds) = reserved {
            self.finish_segment();
            if self.sections.try_reserve(1).is_ok() {
                self.sections.push(PaddedSection {
                    object,
                    section: id,
                    bounds,
                });
            }
        } else if standalone && resizable(section) {
            self.previous = Some(Positioned {
                object,
                section: id,
                place,
                align: section.align as usize,
                unrelocated: self
                    .movable
                    .get(object)
                    .and_then(|sections| sections.get(id))
                    .copied()
                    .unwrap_or(false),
            });
        }
    }

    pub(super) fn finish_segment(&mut self) {
        self.previous = None;
        self.earlier = None;
    }
}

fn slot(size: u64) -> Result<PaddingBounds> {
    let (floor, quantum) = match size {
        1..=32 => (1, 8),
        33..=128 => (33, 128),
        129..=256 => (129, 256),
        257..=4096 => (257, 256),
        4097..=16384 => (4097, 512),
        _ => (16385, 1024),
    };
    let capacity = u32::try_from(align(size, quantum)?)
        .map_err(|_| "section reservation exceeds ELF image limit")?;
    let minimum = (capacity - quantum as u32 + 1).max(floor);
    Ok(PaddingBounds { minimum, capacity })
}

fn movable_sections(
    objects: &[Object<'_>],
    standalone: &[Option<usize>],
) -> Option<Vec<Vec<bool>>> {
    let mut left =
        MAX_MOVABLE_BYTES.checked_sub(objects.len().checked_mul(size_of::<Vec<bool>>())?)?;
    let mut movable = Vec::new();
    movable.try_reserve_exact(objects.len()).ok()?;
    for (object, file) in objects.iter().zip(standalone) {
        let mut sections = Vec::new();
        if file.is_some() {
            let section_count = object.sections.len();
            left = left.checked_sub(section_count)?;
            sections.try_reserve_exact(section_count).ok()?;
            sections.resize(section_count, true);
            for table in object.relocations.tables() {
                sections[table.section] = false;
            }
        }
        movable.push(sections);
    }
    Some(movable)
}

fn reflow(
    elastic: Positioned,
    moved: Positioned,
    anchor: Placement,
    anchor_align: u64,
) -> Option<ReflowCandidate> {
    if !elastic.unrelocated || !moved.unrelocated || elastic.object != moved.object {
        return None;
    }
    let start = elastic.place.offset?;
    let old_len = usize::try_from(elastic.place.size).ok()?;
    let last = anchor.offset?;
    let moved_len = usize::try_from(moved.place.size).ok()?;
    let anchor_align = usize::try_from(anchor_align).ok()?;
    let min_end = last.saturating_sub(anchor_align - 1);
    let earliest = min_end
        .saturating_sub(moved_len)
        .next_multiple_of(moved.align);
    let latest = last.checked_sub(moved_len)? & !(moved.align - 1);
    let minimum = earliest
        .saturating_sub(moved.align - 1)
        .saturating_sub(start)
        .max(1);
    let capacity = latest.checked_sub(start)?.min(old_len.saturating_add(4096));
    let bounds = PaddingBounds {
        minimum: u32::try_from(minimum).ok()?,
        capacity: u32::try_from(capacity).ok()?,
    };
    // Use the ordinary fixed-address slot when the extra capacity cannot move the second section.
    if !bounds.allows(old_len) || start.checked_add(capacity)? <= moved.place.offset? {
        return None;
    }
    Some(ReflowCandidate {
        object: elastic.object,
        elastic: elastic.section,
        moved: moved.section,
        bounds,
        anchor: last,
        anchor_align,
    })
}

fn between(previous: Placement, next: Placement, align: u64) -> Option<PaddingBounds> {
    const MAX_EXTRA_BYTES: usize = 4096;
    let start = previous.offset?;
    let end = next.offset?;
    let align = usize::try_from(align).ok()?;
    // The following section starts at `end` for each cursor in this alignment band.
    let minimum = end
        .saturating_sub(align.checked_sub(1)?)
        .saturating_sub(start)
        .max(1);
    let previous_size = usize::try_from(previous.size).ok()?;
    let capacity = end
        .checked_sub(start)?
        .min(previous_size.saturating_add(MAX_EXTRA_BYTES));
    let bounds = PaddingBounds {
        minimum: u32::try_from(minimum).ok()?,
        capacity: u32::try_from(capacity).ok()?,
    };
    (minimum < capacity && bounds.allows(previous_size)).then_some(bounds)
}

pub(crate) fn resizable(section: &Section<'_>) -> bool {
    section.allocated()
        && section.kind == PROGBITS
        && section.flags & WRITE == 0
        && !section.thread_local()
        && section.size != 0
        && if section.flags & EXEC != 0 {
            section.name == b".text" || section.name.starts_with(b".text.")
        } else {
            section.name == b".rodata" || section.name.starts_with(b".rodata.")
        }
}

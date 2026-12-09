/*
 * Mitts Link — ARM64 compact unwind records and executable unwind indexes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub(super) mod records;

use std::collections::BTreeSet;

use crate::bytes::{range, Result};

use super::commands::push_words;
use super::eh_frame::Fde;
use super::layout::Layout;
use super::live::LiveSections;
use super::object::padded;
use super::relocate::Slots;
use super::resolve::{Inputs, Target};

pub(super) const RECORD_SIZE: usize = 32;
const PAGE_SIZE: usize = 4096;
const RECORDS_PER_PAGE: usize = (PAGE_SIZE - 8) / 8;
const PERSONALITY_MASK: u32 = 0x3000_0000;
const HAS_LSDA: u32 = 0x4000_0000;
const DWARF: u32 = 0x0300_0000;

pub(super) struct Unwind<'a> {
    records: Vec<Record<'a>>,
    dwarf: Vec<Dwarf<'a>>,
    pub personalities: Vec<Target<'a>>,
}

struct Dwarf<'a> {
    object: usize,
    section: usize,
    size: usize,
    record: &'a Fde,
}

struct Record<'a> {
    function: Target<'a>,
    length: u32,
    encoding: u32,
    personality: Option<Target<'a>>,
    lsda: Option<Target<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    start: u32,
    end: u32,
    encoding: u32,
    lsda: Option<u32>,
}

impl<'a> Unwind<'a> {
    pub fn new(inputs: &'a Inputs, live: &LiveSections) -> Result<Self> {
        let mut records = Vec::new();
        let mut personalities = BTreeSet::new();
        let mut dwarf = Vec::new();
        for (object, input) in inputs.objects.iter().enumerate() {
            for (section, data) in input.sections.iter().enumerate() {
                if !live.contains(object, section) {
                    continue;
                }
                dwarf.extend(data.frames.iter().map(|record| Dwarf {
                    object,
                    section,
                    size: data.size,
                    record,
                }));
                if !data.compact_unwind() {
                    continue;
                }
                for record in records::read(inputs, live, object, data)
                    .map_err(|error| format!("{}: {error}", input.name))?
                {
                    if record.encoding & 0x0f00_0000 == DWARF {
                        if !input
                            .sections
                            .iter()
                            .any(|section| section.name == padded(b"__eh_frame"))
                        {
                            return Err(
                                "DWARF compact-unwind entry lacks an EH frame section".into()
                            );
                        }
                        // A missing compact entry lets libunwind use the
                        // linked DWARF FDE instead of an input FDE offset.
                        continue;
                    }
                    personalities.extend(record.personality);
                    records.push(record);
                }
            }
        }
        if personalities.len() > 3 {
            return Err("Mach-O compact unwind can encode at most three personalities".into());
        }
        Ok(Self {
            records,
            dwarf,
            personalities: personalities.into_iter().collect(),
        })
    }

    pub fn size(&self) -> usize {
        let count = self.records.len() + self.dwarf.len();
        if count == 0 {
            return 0;
        }
        let pages = (count * 2).div_ceil(RECORDS_PER_PAGE);
        28 + self.personalities.len() * 4
            + (pages + 1) * 12
            + self
                .records
                .iter()
                .filter(|entry| entry.lsda.is_some())
                .count()
                * 8
            + pages * PAGE_SIZE
    }

    pub fn write(&self, image: &mut [u8], layout: &Layout, slots: &Slots<'a>) -> Result<()> {
        if self.size() == 0 {
            return Ok(());
        }
        let mut entries = Vec::new();
        for record in &self.records {
            let start = image_offset(layout, layout.address(record.function)?)?;
            let end = start
                .checked_add(record.length)
                .ok_or("compact unwind range overflow")?;
            let mut encoding = record.encoding & !(PERSONALITY_MASK | HAS_LSDA);
            if let Some(personality) = record.personality {
                let index = self
                    .personalities
                    .binary_search(&personality)
                    .map_err(|_| "missing compact unwind personality")?;
                encoding |= (index as u32 + 1) << 28;
            }
            let lsda = record
                .lsda
                .map(|target| image_offset(layout, layout.address(target)?))
                .transpose()?;
            if lsda.is_some() {
                encoding |= HAS_LSDA;
            }
            entries.push(Entry {
                start,
                end,
                encoding,
                lsda,
            });
        }
        entries.sort_unstable_by_key(|entry| entry.start);
        entries.dedup();
        if entries.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Err("overlapping native compact unwind function ranges".into());
        }
        let compact = entries.len();
        for dwarf in &self.dwarf {
            let source = layout.section(dwarf.object, dwarf.section, 0)?;
            let file = source
                .file_offset
                .ok_or("missing file bytes for Mach-O EH frames")?;
            let data = &image[range(file, dwarf.size, image.len())?];
            let (start, end) = dwarf.record.addresses(data, source.address)?;
            if start == end {
                continue;
            }
            let (start, end) = (image_offset(layout, start)?, image_offset(layout, end)?);
            let prior = entries[..compact].partition_point(|entry| entry.end <= start);
            if entries[..compact]
                .get(prior)
                .is_some_and(|entry| entry.start < end)
            {
                let mut covered = start;
                for entry in &entries[prior..compact] {
                    if entry.start > covered || covered >= end {
                        break;
                    }
                    covered = entry.end;
                }
                if covered >= end {
                    continue;
                }
                return Err("compact unwind partially overlaps a Mach-O DWARF FDE".into());
            }
            let output = layout.groups[usize::from(source.section) - 1]
                .file_offset
                .ok_or("missing output Mach-O EH frame section")?;
            let fde = file
                .checked_sub(output)
                .and_then(|offset| offset.checked_add(dwarf.record.offset))
                .filter(|&offset| offset <= 0x00ff_ffff)
                .ok_or("Mach-O FDE offset exceeds compact unwind range")?;
            entries.push(Entry {
                start,
                end,
                encoding: DWARF | fde as u32,
                lsda: None,
            });
        }
        if entries.is_empty() {
            return Ok(());
        }
        entries.sort_unstable_by_key(|entry| entry.start);
        entries.dedup();
        let end = entries.last().ok_or("missing compact unwind entries")?.end;
        let mut with_gaps = Vec::new();
        for entry in entries {
            if let Some(previous) = with_gaps.last().copied() {
                let previous: Entry = previous;
                if previous.end > entry.start {
                    return Err("overlapping compact unwind and DWARF function ranges".into());
                }
                if previous.end < entry.start {
                    with_gaps.push(Entry {
                        start: previous.end,
                        end: entry.start,
                        encoding: 0,
                        lsda: None,
                    });
                }
            }
            with_gaps.push(entry);
        }
        let pages = with_gaps.len().div_ceil(RECORDS_PER_PAGE);
        let index = 28 + self.personalities.len() * 4;
        let lsda = index + (pages + 1) * 12;
        let page_start = lsda
            + with_gaps
                .iter()
                .filter(|entry| entry.lsda.is_some())
                .count()
                * 8;
        let mut bytes = Vec::new();
        push_words(
            &mut bytes,
            &[
                1,
                28,
                0,
                28,
                self.personalities.len() as u32,
                index as u32,
                (pages + 1) as u32,
            ],
        );
        for &personality in &self.personalities {
            push_words(
                &mut bytes,
                &[image_offset(
                    layout,
                    slots.got_address(layout, personality)?,
                )?],
            );
        }
        let mut lsda_cursor = lsda;
        for (index, page) in with_gaps.chunks(RECORDS_PER_PAGE).enumerate() {
            push_words(
                &mut bytes,
                &[
                    page[0].start,
                    (page_start + index * PAGE_SIZE) as u32,
                    lsda_cursor as u32,
                ],
            );
            lsda_cursor += page.iter().filter(|entry| entry.lsda.is_some()).count() * 8;
        }
        push_words(&mut bytes, &[end, 0, lsda_cursor as u32]);
        for entry in &with_gaps {
            if let Some(lsda) = entry.lsda {
                push_words(&mut bytes, &[entry.start, lsda]);
            }
        }
        for page in with_gaps.chunks(RECORDS_PER_PAGE) {
            let start = bytes.len();
            push_words(&mut bytes, &[2, (page.len() as u32) << 16 | 8]);
            for entry in page {
                push_words(&mut bytes, &[entry.start, entry.encoding]);
            }
            bytes.resize(start + PAGE_SIZE, 0);
        }
        if bytes.len() > self.size() {
            return Err("compact unwind index exceeds reserved section".into());
        }
        let offset = layout.unwind_offset()?;
        let output = range(offset, bytes.len(), image.len())?;
        image[output].copy_from_slice(&bytes);
        Ok(())
    }
}

fn image_offset(layout: &Layout, address: u64) -> Result<u32> {
    u32::try_from(
        address
            .checked_sub(layout.base)
            .ok_or("compact unwind reference is below image")?,
    )
    .map_err(|_| "compact unwind reference exceeds image range".into())
}

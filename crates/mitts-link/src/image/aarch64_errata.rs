/*
 * Mitts Build — placement workaround for Cortex-A53 erratum 843419
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, range, Result};
use crate::object::Section;

use super::{align, Image};

const WORDS_PER_PAGE: usize = 1024;
const PAGE: usize = 4 * WORDS_PER_PAGE;

pub(crate) fn a53_code_start(cursor: u64, section: &Section<'_>) -> Result<u64> {
    let alignment = section.align.max(4);
    let start = align(cursor, alignment)?;
    if !has_boundary_adrp(section.data, start) {
        return Ok(start);
    }
    // Both sequences in the Cortex-A53 errata notice need an ADRP at
    // 0xff8 or 0xffc. Preserve the input's internal distances by changing
    // its starting phase. This can conservatively reject a dense section.
    let mut forbidden = [false; WORDS_PER_PAGE];
    for (offset, instruction) in section.data.as_chunks::<4>().0.iter().enumerate() {
        if is_adrp(*instruction) {
            let phase = offset % WORDS_PER_PAGE;
            forbidden[(2 * WORDS_PER_PAGE - 2 - phase) % WORDS_PER_PAGE] = true;
            forbidden[(2 * WORDS_PER_PAGE - 1 - phase) % WORDS_PER_PAGE] = true;
        }
    }
    let step = index(alignment)?;
    (0..PAGE)
        .step_by(step)
        .map(|padding| start + padding as u64)
        .find(|candidate| !forbidden[(*candidate as usize % PAGE) / 4])
        .ok_or_else(|| {
            format!(
                "cannot place {} with the Cortex-A53 843419 workaround",
                String::from_utf8_lossy(section.name)
            )
        })
}

impl Image {
    pub(super) fn verify_a53_layout(&self) -> Result<()> {
        for segment in self
            .segments
            .iter()
            .filter(|segment| segment.flags & 1 != 0)
        {
            let span = range(
                index(segment.offset)?,
                index(segment.file_size)?,
                self.bytes.len(),
            )?;
            if has_boundary_adrp(&self.bytes[span], self.base + segment.offset) {
                return Err("Cortex-A53 843419 verification found ADRP at a page boundary".into());
            }
        }
        Ok(())
    }
}

fn has_boundary_adrp(bytes: &[u8], start: u64) -> bool {
    let phase = start as usize % PAGE;
    [PAGE - 8, PAGE - 4].into_iter().any(|boundary| {
        let offset = (boundary + PAGE - phase) % PAGE;
        (offset..bytes.len().saturating_sub(3))
            .step_by(PAGE)
            .any(|at| is_adrp(bytes[at..at + 4].try_into().unwrap()))
    })
}

fn is_adrp(instruction: [u8; 4]) -> bool {
    u32::from_le_bytes(instruction) & 0x9f00_0000 == 0x9000_0000
}

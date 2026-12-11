/*
 * Mitts Build — writable ELF segment addresses
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, Result};
use crate::object::{Section, NOBITS};

use super::{align, Image, Placement, MAX_IMAGE_SIZE};

pub(super) struct Segment {
    pub(super) flags: u32,
    pub(super) offset: u64,
    pub(super) file_size: u64,
    pub(super) mem_size: u64,
}

pub fn place_section(
    cursor: u64,
    base: u64,
    section: &Section<'_>,
    placement: &mut Option<Placement>,
) -> Result<u64> {
    let offset = align(cursor, section.align)?;
    let end = offset
        .checked_add(section.size)
        .ok_or("ELF image size overflow")?;
    if end > MAX_IMAGE_SIZE {
        return Err("ELF memory image exceeds 2 GiB".into());
    }
    *placement = Some(Placement {
        address: base + offset,
        offset: if section.kind == NOBITS {
            None
        } else {
            Some(index(offset)?)
        },
        size: section.size,
    });
    Ok(end)
}

impl Image {
    pub fn loader_writable(&self, offset: usize, size: usize) -> bool {
        let offset = offset as u64;
        self.segments.last().is_some_and(|segment| {
            segment.flags & 2 != 0
                && offset >= segment.offset
                && offset + size as u64 <= segment.offset + segment.file_size
        })
    }

    pub(crate) fn writable_start(&self) -> Option<u64> {
        self.segments
            .iter()
            .find(|segment| segment.flags & 2 != 0)
            .map(|segment| self.base + segment.offset)
    }
}

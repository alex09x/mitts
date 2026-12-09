/*
 * Mitts Link — Compact ranges in a saved ELF image
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct OutputRange(u64);

impl OutputRange {
    pub(super) fn new(start: usize, end: usize) -> Option<Self> {
        let start = u32::try_from(start).ok()?;
        let end = u32::try_from(end).ok()?;
        // Saved images are bounded to 128 MiB. Sorting the word sorts first
        // by start and then by end, with one word moved per range.
        Some(Self((u64::from(start) << 32) | u64::from(end)))
    }

    pub(super) fn start(self) -> usize {
        (self.0 >> 32) as usize
    }

    pub(super) fn end(self) -> usize {
        self.0 as u32 as usize
    }
}

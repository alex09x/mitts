/*
 * Mitts Link — Decode bounded incremental linker proofs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::MAX_SUFFIXES;
use crate::incremental::DeadSection;

pub(super) struct Reader<'a>(pub(super) &'a [u8]);

pub(super) fn reserve<T>(data: &mut Vec<T>, count: usize, budget: &mut usize) -> Option<()> {
    *budget = budget.checked_sub(count.checked_mul(size_of::<T>())?)?;
    data.try_reserve_exact(count).ok()
}

impl Reader<'_> {
    pub(super) fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (field, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*field)
    }

    pub(super) fn size(&mut self) -> Option<usize> {
        usize::try_from(u64::from_le_bytes(self.take()?)).ok()
    }

    pub(super) fn dead_sections(&mut self, budget: &mut usize) -> Option<Vec<DeadSection>> {
        let count = self.size()?;
        if count == 0 || count > u16::MAX as usize || count > self.0.len() / 16 {
            return None;
        }
        let mut sections = Vec::<DeadSection>::new();
        reserve(&mut sections, count, budget)?;
        for _ in 0..count {
            let section = self.size()?;
            if section == 0
                || section >= u16::MAX as usize
                || sections.last().is_some_and(|last| last.section >= section)
            {
                return None;
            }
            sections.push(DeadSection {
                section,
                minimum: u64::from_le_bytes(self.take()?),
            });
        }
        Some(sections)
    }

    pub(super) fn suffixes(&mut self, budget: &mut usize) -> Option<Vec<u64>> {
        let count = self.size()?;
        if count > MAX_SUFFIXES || count > self.0.len() / 8 {
            return None;
        }
        let mut suffixes = Vec::new();
        reserve(&mut suffixes, count, budget)?;
        for _ in 0..count {
            suffixes.push(u64::from_le_bytes(self.take()?));
        }
        Some(suffixes)
    }

    pub(super) fn ranges(&mut self, limit: usize, budget: &mut usize) -> Option<Vec<Range<usize>>> {
        let count = self.size()?;
        if count > self.0.len() / 16 {
            return None;
        }
        let mut ranges = Vec::new();
        reserve(&mut ranges, count, budget)?;
        for _ in 0..count {
            let start = self.size()?;
            let next = self.size()?;
            if start >= next || next > limit {
                return None;
            }
            ranges.push(start..next);
        }
        Some(ranges)
    }
}

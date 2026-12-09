/*
 * Mitts Link — Input snapshots used to prove a reusable layout
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use blake3::Hasher;

use crate::archive::{MAGIC, THIN};
use crate::bytes::Result;
use crate::object;

use super::{Contents, InputFile};

pub(super) struct Snapshot {
    pub(super) bytes: Vec<u8>,
    pub(super) archive_reads: RecordedRanges,
}

pub(super) struct ArchiveRecord {
    pub(super) len: usize,
    pub(super) member_hints: Vec<Range<usize>>,
    digest: Hasher,
    reads: RecordedRanges,
}

#[derive(Clone)]
pub struct ReadBudget(Rc<Cell<Option<usize>>>);

impl Default for ReadBudget {
    fn default() -> Self {
        // This bounds trace allocations even for archives with many unused members.
        Self(Rc::new(Cell::new(Some(262_144))))
    }
}

impl ReadBudget {
    fn valid(&self) -> bool {
        self.0.get().is_some()
    }
}

pub struct RecordedRanges {
    budget: ReadBudget,
    ranges: RefCell<Vec<Range<usize>>>,
}

impl RecordedRanges {
    fn new(budget: ReadBudget) -> Self {
        Self {
            budget,
            ranges: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.budget.valid()
    }

    pub(super) fn observe(&self, range: Range<usize>) -> bool {
        if range.is_empty() {
            return true;
        }
        let mut ranges = self.ranges.borrow_mut();
        let budget = self.budget.0.get().and_then(|count| count.checked_sub(1));
        if budget.is_none() || ranges.try_reserve(1).is_err() {
            self.budget.0.set(None);
            return false;
        }
        self.budget.0.set(budget);
        ranges.push(range);
        true
    }
}

pub struct ArchiveProof {
    pub len: usize,
    pub digest: [u8; 32],
    pub reads: Vec<Range<usize>>,
    pub member_hints: Vec<Range<usize>>,
}

impl ArchiveRecord {
    fn new(budget: ReadBudget) -> Self {
        Self {
            len: 0,
            member_hints: Vec::new(),
            digest: Hasher::new(),
            reads: RecordedRanges::new(budget),
        }
    }

    pub(super) fn reset(&mut self, len: usize) {
        self.len = len;
        self.member_hints.clear();
        self.digest = Hasher::new();
        self.reads.ranges.borrow_mut().clear();
    }

    pub(super) fn observe(&mut self, offset: usize, bytes: &[u8]) {
        if self.reads.observe(offset..offset + bytes.len()) {
            self.digest.update(bytes);
        }
    }
}

impl InputFile {
    pub fn install_snapshot(&self, data: Vec<u8>, budget: ReadBudget) -> Result<()> {
        if data.starts_with(THIN) {
            return Err("thin archives are unsupported".into());
        }
        self.contents
            .set(Contents::Snapshot(Box::new(Snapshot {
                bytes: data,
                archive_reads: RecordedRanges::new(budget),
            })))
            .map_err(|_| "input was already read".into())
    }

    pub fn snapshot(&self) -> Option<&[u8]> {
        match self.contents.get() {
            Some(Contents::Snapshot(snapshot)) => Some(&snapshot.bytes),
            _ => None,
        }
    }

    pub fn snapshot_reads(&self, keep_rustc: bool) -> Option<Vec<Range<usize>>> {
        let Contents::Snapshot(snapshot) = self.contents.get()? else {
            return None;
        };
        if !snapshot.bytes.starts_with(MAGIC) {
            object::for_each_observed_range(&snapshot.bytes, keep_rustc, |range| {
                snapshot.archive_reads.observe(range)
            })
            .ok()?;
        }
        Some(std::mem::take(
            &mut *snapshot.archive_reads.ranges.borrow_mut(),
        ))
    }

    pub fn observe_archive_reads(&self, budget: ReadBudget) {
        self.archive_record
            .get_or_init(|| RefCell::new(ArchiveRecord::new(budget)));
    }

    pub fn archive_proof(&self) -> Option<ArchiveProof> {
        let record = self.archive_record.get()?.borrow();
        if !record.reads.valid() || record.reads.ranges.borrow().is_empty() {
            return None;
        }
        let reads = std::mem::take(&mut *record.reads.ranges.borrow_mut());
        Some(ArchiveProof {
            len: record.len,
            digest: *record.digest.finalize().as_bytes(),
            reads,
            member_hints: record.member_hints.clone(),
        })
    }

    pub fn recording_valid(&self) -> bool {
        if let Some(Contents::Snapshot(snapshot)) = self.contents.get() {
            return snapshot.archive_reads.valid();
        }
        self.archive_record
            .get()
            .is_none_or(|record| record.borrow().reads.valid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausting_a_read_budget_invalidates_other_archive_proofs() {
        let budget = ReadBudget(Rc::new(Cell::new(Some(1))));
        let first = RecordedRanges::new(budget.clone());
        let second = RecordedRanges::new(budget);
        assert!(first.observe(0..8));
        assert!(!second.observe(0..8));
        assert!(!first.valid());
        assert!(!second.valid());
        assert!(second.ranges.borrow().is_empty());
    }
}

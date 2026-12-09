/*
 * Mitts Link — Decode saved relocation targets only when used
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use crate::bytes::{u32_at, u64_at};

use super::MAX_TARGETS;

pub(in crate::incremental) const TARGET_BYTES: usize = 32;

pub(in crate::incremental) enum Targets {
    Recorded(Vec<Target>),
    Encoded(Range<usize>),
}

pub(super) enum TargetView<'a> {
    Recorded(&'a [Target]),
    Encoded(&'a [[u8; TARGET_BYTES]]),
}

#[derive(Clone, Copy)]
pub(in crate::incremental) struct Target {
    pub(super) symbol: usize,
    pub(super) kind: u32,
    pub(super) order: usize,
    pub(super) offset: usize,
    pub(super) addend: i64,
}

impl Target {
    pub(super) fn key(&self) -> (usize, u32) {
        (self.symbol, self.kind)
    }

    fn decode(bytes: &[u8; TARGET_BYTES]) -> Option<Self> {
        Some(Self {
            symbol: usize::try_from(u64_at(bytes, 0).ok()?).ok()?,
            kind: u32_at(bytes, 8).ok()?,
            order: u32_at(bytes, 12).ok()? as usize,
            offset: usize::try_from(u64_at(bytes, 16).ok()?).ok()?,
            addend: u64_at(bytes, 24).ok()? as i64,
        })
    }
}

impl Targets {
    pub(in crate::incremental) fn len(&self) -> usize {
        match self {
            Self::Recorded(targets) => targets.len(),
            Self::Encoded(range) => range.len() / TARGET_BYTES,
        }
    }

    pub(in crate::incremental) fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        let Self::Recorded(targets) = self else {
            return None;
        };
        for target in targets {
            bytes.extend_from_slice(&(target.symbol as u64).to_le_bytes());
            bytes.extend_from_slice(&target.kind.to_le_bytes());
            bytes.extend_from_slice(&(target.order as u32).to_le_bytes());
            bytes.extend_from_slice(&(target.offset as u64).to_le_bytes());
            bytes.extend_from_slice(&target.addend.to_le_bytes());
        }
        Some(())
    }

    pub(super) fn load<'a>(
        &'a self,
        proof_bytes: &'a [u8],
        section_len: usize,
    ) -> Option<TargetView<'a>> {
        let range = match self {
            Self::Recorded(targets) => return Some(TargetView::Recorded(targets)),
            Self::Encoded(range) => range.clone(),
        };
        let (entries, tail) = proof_bytes.get(range)?.as_chunks::<TARGET_BYTES>();
        let count = entries.len();
        if !tail.is_empty() || !(1..=MAX_TARGETS).contains(&count) {
            return None;
        }
        let mut previous = None;
        let mut used = [false; MAX_TARGETS];
        for bytes in entries {
            let target = Target::decode(bytes)?;
            if target.order >= count
                || std::mem::replace(&mut used[target.order], true)
                || target.offset.checked_add(4)? > section_len
                || previous.is_some_and(|old| old >= target.key())
            {
                return None;
            }
            previous = Some(target.key());
        }
        Some(TargetView::Encoded(entries))
    }
}

impl TargetView<'_> {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Recorded(targets) => targets.len(),
            Self::Encoded(entries) => entries.len(),
        }
    }

    pub(super) fn find(&self, key: (usize, u32)) -> Option<Target> {
        match self {
            Self::Recorded(targets) => {
                Some(targets[targets.binary_search_by_key(&key, Target::key).ok()?])
            }
            Self::Encoded(entries) => {
                let key = (key.0 as u64, key.1);
                let index = entries
                    .binary_search_by_key(&key, |bytes| {
                        let (symbol, rest) = bytes.split_first_chunk::<8>().unwrap();
                        let (kind, _) = rest.split_first_chunk::<4>().unwrap();
                        (u64::from_le_bytes(*symbol), u32::from_le_bytes(*kind))
                    })
                    .ok()?;
                Target::decode(&entries[index])
            }
        }
    }
}

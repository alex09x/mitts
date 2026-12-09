/*
 * Mitts Link — Saved plans for relocations to moving data symbols
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::super::symbol_motion::{
    SymbolMotion, SymbolWrite, MAX_MOVING_SYMBOLS, MAX_MOVING_WRITES,
};
use super::{push_size, reserve, OutputRange, Proof, Reader};

pub(super) fn encoded_bytes(motions: &[SymbolMotion]) -> Option<usize> {
    motions.iter().try_fold(8usize, |size, motion| {
        motion
            .writes
            .iter()
            .try_fold(size.checked_add(40)?, |bytes, write| {
                bytes.checked_add(if matches!(write, SymbolWrite::Relative { .. }) {
                    17
                } else {
                    9
                })
            })
    })
}

pub(super) fn decoded_bytes(motions: &[SymbolMotion]) -> Option<usize> {
    motions.iter().try_fold(0usize, |bytes, motion| {
        bytes.checked_add(size_of::<SymbolMotion>())?.checked_add(
            motion
                .writes
                .len()
                .checked_mul(size_of::<SymbolWrite>() + 2 * size_of::<Range<usize>>())?,
        )
    })
}

pub(super) fn write(bytes: &mut Vec<u8>, motions: &[SymbolMotion]) {
    push_size(bytes, motions.len());
    for motion in motions {
        push_size(bytes, motion.file);
        push_size(bytes, motion.symbol);
        push_size(bytes, motion.section);
        bytes.extend_from_slice(&motion.value.to_le_bytes());
        push_size(bytes, motion.writes.len());
        for &write in &motion.writes {
            match write {
                SymbolWrite::Pc32(at) => {
                    bytes.push(0);
                    push_size(bytes, at);
                }
                SymbolWrite::Absolute(at) => {
                    bytes.push(1);
                    push_size(bytes, at);
                }
                SymbolWrite::Relative { word, addend } => {
                    bytes.push(2);
                    push_size(bytes, word);
                    push_size(bytes, addend);
                }
            }
        }
    }
}

pub(super) fn read(
    reader: &mut Reader<'_>,
    files: &[Proof],
    outputs: &[OutputRange],
    image_len: usize,
    budget: &mut usize,
) -> Option<Vec<SymbolMotion>> {
    let count = reader.size()?;
    if count == 0 {
        return Some(Vec::new());
    }
    if count > MAX_MOVING_SYMBOLS || count > reader.0.len() / 40 {
        return None;
    }
    let mut motions = Vec::<SymbolMotion>::new();
    reserve(&mut motions, count, budget)?;
    let mut ranges = Vec::<Range<usize>>::new();
    let mut remaining = MAX_MOVING_WRITES;
    for _ in 0..count {
        let file = reader.size()?;
        let symbol = reader.size()?;
        let section = reader.size()?;
        let value = u64::from_le_bytes(reader.take()?);
        let count = reader.size()?;
        remaining = remaining.checked_sub(count)?;
        let proof = files.get(file)?;
        let shape = proof.shape.as_ref()?;
        if motions
            .last()
            .is_some_and(|prior| (prior.file, prior.symbol) >= (file, symbol))
            || count > reader.0.len() / 9
            || !proof
                .patches
                .iter()
                .zip(&shape.locations)
                .any(|(patch, at)| {
                    at.section == section
                        && at.offset == 0
                        && patch.padding.capacity != 0
                        && value < patch.len as u64
                })
        {
            return None;
        }
        let mut writes = Vec::new();
        reserve(&mut writes, count, budget)?;
        reserve(&mut ranges, count.checked_mul(2)?, budget)?;
        for _ in 0..count {
            let kind = reader.take::<1>()?[0];
            let offset = reader.size()?;
            let write = match kind {
                0 => SymbolWrite::Pc32(offset),
                1 => SymbolWrite::Absolute(offset),
                2 => {
                    let addend = reader.size()?;
                    if addend < crate::image::EHDR + 16 {
                        return None;
                    }
                    SymbolWrite::Relative {
                        word: offset,
                        addend,
                    }
                }
                _ => return None,
            };
            for range in write.spans()?.into_iter().flatten() {
                let next = outputs.partition_point(|output| output.end() <= range.start);
                if range.start < crate::image::EHDR
                    || range.end > image_len
                    || outputs
                        .get(next)
                        .is_some_and(|output| output.start() < range.end)
                {
                    return None;
                }
                ranges.push(range);
            }
            writes.push(write);
        }
        motions.push(SymbolMotion {
            file,
            symbol,
            section,
            value,
            writes,
        });
    }
    ranges.sort_unstable_by_key(|range| range.start);
    ranges
        .windows(2)
        .all(|pair| pair[0].end <= pair[1].start)
        .then_some(motions)
}

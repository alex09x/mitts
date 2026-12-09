/*
 * Mitts Link — Replay relocations to moved labels in reserved string sections
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use crate::bytes::{index, read, u16_at, u64_at};
use crate::object::{Section, Symbol, EXEC, WRITE};

use super::{names::private_symbol, Verified};

const SHF_MERGE_STRINGS: u64 = 0x10 | 0x20;
pub(crate) const MAX_MOVING_SYMBOLS: usize = 256;
pub(crate) const MAX_MOVING_WRITES: usize = 4096;

#[derive(Clone, Copy)]
pub(crate) enum SymbolWrite {
    Pc32(usize),
    Absolute(usize),
    Relative { word: usize, addend: usize },
}

pub(crate) struct SymbolMotion {
    pub(crate) file: usize,
    pub(crate) symbol: usize,
    pub(crate) section: usize,
    pub(crate) value: u64,
    pub(crate) writes: Vec<SymbolWrite>,
}

pub(crate) fn eligible(symbol: &Symbol<'_>, section: &Section<'_>) -> bool {
    symbol.kind == 1
        && (symbol.binding == 0 || private_symbol(symbol))
        && !symbol.name.is_empty()
        && crate::image::resizable(section)
        && section.flags & (SHF_MERGE_STRINGS | WRITE | EXEC) == SHF_MERGE_STRINGS
        && section.entsize == 1
        && symbol.size != 0
        && symbol
            .value
            .checked_add(symbol.size)
            .is_some_and(|end| end <= section.size)
}

impl SymbolWrite {
    pub(super) fn spans(self) -> Option<[Option<Range<usize>>; 2]> {
        let span = |start: usize, width| Some(start..start.checked_add(width)?);
        Some(match self {
            Self::Pc32(at) => [Some(span(at, 4)?), None],
            Self::Absolute(at) => [Some(span(at, 8)?), None],
            Self::Relative { word, addend } => [
                Some(span(word, 8)?),
                Some(span(addend.checked_sub(16)?, 24)?),
            ],
        })
    }

    pub(super) fn apply(self, image: &mut [u8], delta: i64) -> Option<()> {
        let absolute =
            |image: &[u8], at| u64::from_le_bytes(read(image, at).ok()?).checked_add_signed(delta);
        match self {
            Self::Pc32(at) => {
                let before = i32::from_le_bytes(read(image, at).ok()?);
                let value = i32::try_from(i64::from(before).checked_add(delta)?).ok()?;
                image[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            Self::Absolute(at) => {
                let value = absolute(image, at)?;
                image[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
            Self::Relative { word, addend } => {
                // Mitts lays out PIE segments with identical file offsets and
                // virtual addresses. The loader record precedes its addend.
                let target = u64::from_le_bytes(read(image, addend.checked_sub(16)?).ok()?);
                let info = u64::from_le_bytes(read(image, addend.checked_sub(8)?).ok()?);
                let previous = read::<8>(image, word).ok()?;
                if target != word as u64 || info != 8 || read::<8>(image, addend).ok()? != previous
                {
                    return None;
                }
                let value = absolute(image, word)?.to_le_bytes();
                image[word..word + 8].copy_from_slice(&value);
                image[addend..addend + 8].copy_from_slice(&value);
            }
        }
        Some(())
    }
}

pub(super) fn apply(
    image: &mut [u8],
    motions: &[SymbolMotion],
    updates: &[Verified],
) -> Option<()> {
    if motions.is_empty()
        || !updates
            .iter()
            .any(|update| update.symbol_deltas.iter().any(|&delta| delta != 0))
    {
        return Some(());
    }
    // Every saved write belongs to a loadable section after the program
    // headers. Keep those headers out of the allowed output ranges.
    let headers = index(u64_at(image, 32).ok()?).ok()?;
    let entry_size = usize::from(u16_at(image, 54).ok()?);
    let count = usize::from(u16_at(image, 56).ok()?);
    let first_payload = headers.checked_add(entry_size.checked_mul(count)?)?;
    for motions in motions.chunk_by(|left, right| left.file == right.file) {
        let deltas = &updates[motions[0].file].symbol_deltas;
        if deltas.is_empty() {
            continue;
        }
        if deltas.len() != motions.len() {
            return None;
        }
        for (motion, &delta) in motions.iter().zip(deltas).filter(|(_, delta)| **delta != 0) {
            for &write in &motion.writes {
                if write
                    .spans()?
                    .into_iter()
                    .flatten()
                    .any(|span| span.start < first_payload)
                {
                    return None;
                }
                write.apply(image, delta)?;
            }
        }
    }
    Some(())
}

pub(super) fn for_file(motions: &[SymbolMotion], file: usize) -> &[SymbolMotion] {
    let start = motions.partition_point(|motion| motion.file < file);
    let stop = motions.partition_point(|motion| motion.file <= file);
    &motions[start..stop]
}

pub(super) fn displacements(
    object: &crate::object::Object<'_>,
    motions: &[SymbolMotion],
) -> Option<Vec<i64>> {
    motions
        .iter()
        .map(|motion| {
            let symbol = object.symbols.get(motion.symbol)?;
            let section = object.sections.get(motion.section)?;
            if usize::from(symbol.section) != motion.section || !eligible(symbol, section) {
                return None;
            }
            i64::try_from(symbol.value)
                .ok()?
                .checked_sub(i64::try_from(motion.value).ok()?)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::SymbolWrite;

    #[test]
    fn relative_pointer_and_loader_addend_move_together() {
        let mut image = [0u8; 80];
        image[16..24].copy_from_slice(&11u64.to_le_bytes());
        image[40..48].copy_from_slice(&16u64.to_le_bytes());
        image[48..56].copy_from_slice(&8u64.to_le_bytes());
        image[56..64].copy_from_slice(&11u64.to_le_bytes());

        let write = SymbolWrite::Relative {
            word: 16,
            addend: 56,
        };
        assert_eq!(write.apply(&mut image, 4), Some(()));
        assert_eq!(image[16..24], 15u64.to_le_bytes());
        assert_eq!(image[56..64], 15u64.to_le_bytes());

        image[48] = 1;
        assert_eq!(write.apply(&mut image, 4), None);
        assert_eq!(image[16..24], 15u64.to_le_bytes());
    }
}

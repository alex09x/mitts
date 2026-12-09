/*
 * Mitts Link — Lookup helpers for relocatable object proofs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::{Location, Witness};
use crate::incremental::names::{llvm_name, private_symbol};
use crate::incremental::Patch;
use crate::object::Object;

pub(super) fn witness(bytes: &[u8], object: &Object<'_>, protected: &[u64]) -> Option<Witness> {
    object.symbols.iter().find_map(|symbol| {
        if !private_symbol(symbol) {
            return None;
        }
        let (_, suffix) = llvm_name(symbol.name)?;
        if protected.binary_search(&suffix).is_ok() {
            return None;
        }
        // Sample the end of a private name and its NUL terminator. This only
        // selects a verifier; it does not prove that the object is unchanged.
        let offset = (symbol.name.as_ptr() as usize)
            .checked_sub(bytes.as_ptr() as usize)?
            .checked_add(symbol.name.len().checked_sub(7)?)?;
        let sample: [u8; 8] = bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
        Some(Witness {
            offset,
            bytes: sample,
        })
    })
}

pub(super) fn patch_locations(ranges: &[Range<usize>], patches: &[Patch]) -> Option<Vec<Location>> {
    let mut sections: Vec<_> = ranges
        .iter()
        .enumerate()
        .filter(|(_, range)| !range.is_empty())
        .collect();
    sections.sort_unstable_by_key(|(_, range)| range.start);
    patches
        .iter()
        .map(|patch| {
            let index = sections.partition_point(|(_, range)| {
                range.end < patch.source || range.end == patch.source && patch.len != 0
            });
            let &(section, range) = sections.get(index)?;
            if patch.source < range.start || patch.source.checked_add(patch.len)? > range.end {
                return None;
            }
            Some(Location {
                section,
                offset: patch.source - range.start,
            })
        })
        .collect()
}

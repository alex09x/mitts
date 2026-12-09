/*
 * Mitts Link — Rejecting incompatible layouts before archive verification
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cmp::Reverse;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use crate::input_file::read_file_at;
use crate::object::{probe_allocation_sizes, PaddingMask, PADDING_MASK_BYTES};
use crate::options::Options;

use super::{
    open_regular,
    state_image::{ALLOCATION_RECORD_BYTES, INPUT_SUMMARY_BYTES, MOVABLE_SYMBOL_VALUES},
    MAX_SINGLE_SNAPSHOT_BYTES,
};

#[derive(Clone, Copy)]
pub(super) struct InputObservation {
    size: u64,
    modified: Option<SystemTime>,
}

const MAX_PROBES: usize = 2;

struct Probe<'a> {
    difference: u64,
    newer: Option<SystemTime>,
    path: &'a Path,
    expected: &'a [u8; 32],
    mask: &'a [u8; PADDING_MASK_BYTES],
    include_symbol_values: bool,
}

pub(super) fn allows_reuse(
    options: &Options,
    summary: &[[u8; INPUT_SUMMARY_BYTES]],
    observed: Option<&[Option<InputObservation>]>,
    recorded_at: Option<SystemTime>,
) -> bool {
    let mut candidates = Vec::new();
    for (index, (input, entry)) in options.inputs.files.iter().zip(summary).enumerate() {
        let Some((allocation, _)) = entry.split_first_chunk::<ALLOCATION_RECORD_BYTES>() else {
            continue;
        };
        let Some((len, rest)) = allocation.split_first_chunk::<8>() else {
            continue;
        };
        let Some((digest, mask)) = rest.split_first_chunk::<32>() else {
            continue;
        };
        let Ok(mask) = <&[u8; PADDING_MASK_BYTES]>::try_from(mask) else {
            continue;
        };
        let allocation = u64::from_le_bytes(*len);
        let expected_len = allocation & !MOVABLE_SYMBOL_VALUES;
        if expected_len == 0 {
            continue;
        }
        let Some(input_state) =
            observed.map_or_else(|| observe(&input.path), |inputs| inputs[index])
        else {
            continue;
        };
        let difference = input_state.size.abs_diff(expected_len);
        // Timestamps only select probes. The byte proofs determine reuse.
        let newer = input_state
            .modified
            .filter(|modified| recorded_at.is_some_and(|recorded| *modified > recorded));
        if difference != 0 || newer.is_some() {
            candidates.push(Probe {
                difference,
                newer,
                path: &input.path,
                expected: digest,
                mask,
                include_symbol_values: allocation & MOVABLE_SYMBOL_VALUES == 0,
            });
        }
    }
    for probe in ordered_probes(&mut candidates) {
        let Some((mut file, metadata)) = open_regular(probe.path) else {
            continue;
        };
        if metadata.len() > MAX_SINGLE_SNAPSHOT_BYTES {
            continue;
        }
        let Some(observed) = probe_allocation_sizes(
            metadata.len() as usize,
            &PaddingMask(*probe.mask),
            probe.include_symbol_values,
            |offset, data| read_file_at(&mut file, offset as u64, data),
        ) else {
            continue;
        };
        if &observed != probe.expected {
            return false;
        }
    }
    true
}

fn ordered_probes<'list, 'input>(
    candidates: &'list mut [Probe<'input>],
) -> impl Iterator<Item = &'list Probe<'input>> {
    candidates.sort_unstable_by_key(|probe| Reverse((probe.difference, probe.newer)));
    let first_same_size = candidates.partition_point(|probe| probe.difference != 0);
    let (resized, same_size) = candidates.split_at(first_same_size);
    // Keep the original allowance for resizes. At most one extra probe
    // checks a recently written same-size input when both classes occur.
    let same_size_limit = if resized.is_empty() { MAX_PROBES } else { 1 };
    resized
        .iter()
        .take(MAX_PROBES)
        .chain(same_size.iter().take(same_size_limit))
}

pub(super) fn compare_slots(
    options: &Options,
    primary: &[[u8; INPUT_SUMMARY_BYTES]],
    previous: &[[u8; INPUT_SUMMARY_BYTES]],
) -> (bool, Vec<Option<InputObservation>>) {
    let mut distances = [(0, 0u64); 2];
    let mut observed = Vec::with_capacity(primary.len());
    for ((input, primary), previous) in options.inputs.files.iter().zip(primary).zip(previous) {
        let sizes = [primary, previous].map(|summary| {
            u64::from_le_bytes(summary[..8].try_into().unwrap()) & !MOVABLE_SYMBOL_VALUES
        });
        let observation = (sizes != [0, 0]).then(|| observe(&input.path)).flatten();
        observed.push(observation);
        if sizes.contains(&0) {
            continue;
        }
        if let Some(InputObservation { size, .. }) = observation {
            for (prior, (wrong, bytes)) in sizes.into_iter().zip(&mut distances) {
                let difference = size.abs_diff(prior);
                *wrong += usize::from(difference != 0);
                *bytes = bytes.saturating_add(difference);
            }
        }
    }
    // This is only an ordering hint. Both the input proofs and the image
    // checksum still have to pass before using either layout.
    (distances[1] < distances[0], observed)
}

fn observe(path: &Path) -> Option<InputObservation> {
    let metadata = fs::metadata(path).ok()?;
    metadata.is_file().then(|| InputObservation {
        size: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

#[cfg(target_os = "linux")]
pub(super) fn hint_archives(options: &Options, summary: &[[u8; INPUT_SUMMARY_BYTES]]) {
    for (input, entry) in options.inputs.files.iter().zip(summary) {
        let (_, tail) = entry.split_at(ALLOCATION_RECORD_BYTES);
        let Some((len, ranges)) = tail.split_first_chunk::<8>() else {
            continue;
        };
        let Ok(len) = usize::try_from(u64::from_le_bytes(*len)) else {
            continue;
        };
        if len != 0 {
            let ranges = ranges.as_chunks::<16>().0.iter().filter_map(|span| {
                let (start, end) = span.split_first_chunk::<8>()?;
                let start = usize::try_from(u64::from_le_bytes(*start)).ok()?;
                let end = usize::try_from(u64::from_le_bytes(end.try_into().ok()?)).ok()?;
                Some(start..end)
            });
            input.hint_archive_members(len, ranges);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_same_size_edit_gets_a_probe_alongside_resized_inputs() {
        let probe = |path, difference, age| Probe {
            difference,
            newer: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(age)),
            path: Path::new(path),
            expected: &[0; 32],
            mask: &[0; PADDING_MASK_BYTES],
            include_symbol_values: true,
        };
        let mut candidates = [
            probe("old.o", 0, 1),
            probe("small-growth.o", 12, 2),
            probe("same-size.o", 0, 3),
            probe("large-growth.o", 24, 2),
        ];
        let names: Vec<_> = ordered_probes(&mut candidates)
            .map(|probe| probe.path)
            .collect();
        assert_eq!(
            names,
            [
                Path::new("large-growth.o"),
                Path::new("small-growth.o"),
                Path::new("same-size.o")
            ]
        );
    }
}

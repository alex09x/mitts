/*
 * Mitts Link — Incremental input summaries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::input_file::MAX_ARCHIVE_MEMBER_HINTS;

use super::super::state_image::{
    ALLOCATION_RECORD_BYTES, ARCHIVE_HINT_BYTES, INPUT_SUMMARY_BYTES, MOVABLE_SYMBOL_VALUES,
};
use super::super::symbol_motion::{for_file, SymbolMotion};
use super::{push_size, Proof};

pub(super) fn write_suffixes(bytes: &mut Vec<u8>, suffixes: &[u64]) {
    push_size(bytes, suffixes.len());
    for suffix in suffixes {
        bytes.extend_from_slice(&suffix.to_le_bytes());
    }
}

pub(super) fn write(bytes: &mut Vec<u8>, files: &[Proof], motions: &[SymbolMotion]) {
    push_size(bytes, files.len());
    for (index, file) in files.iter().enumerate() {
        if let Some(shape) = &file.shape {
            let flag = if for_file(motions, index).is_empty() {
                0
            } else {
                MOVABLE_SYMBOL_VALUES
            };
            bytes.extend_from_slice(&(file.len as u64 | flag).to_le_bytes());
            bytes.extend_from_slice(&shape.allocation_sizes);
            bytes.extend_from_slice(&shape.padding_mask.0);
        } else {
            bytes.extend_from_slice(&[0; ALLOCATION_RECORD_BYTES]);
        }
        if file.member_hints.is_empty() {
            bytes.extend_from_slice(&[0; ARCHIVE_HINT_BYTES]);
            continue;
        }
        push_size(bytes, file.len);
        for slot in 0..MAX_ARCHIVE_MEMBER_HINTS {
            if let Some(range) = file.member_hints.get(slot) {
                push_size(bytes, range.start);
                push_size(bytes, range.end);
            } else {
                bytes.extend_from_slice(&[0; 16]);
            }
        }
    }
}

pub(super) fn validate_movements(
    summaries: &[u8],
    motions: &[SymbolMotion],
    reflow: bool,
) -> Option<()> {
    if reflow && !motions.is_empty() {
        return None;
    }
    for (index, summary) in summaries
        .as_chunks::<INPUT_SUMMARY_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        let len = u64::from_le_bytes(*summary.first_chunk::<8>()?);
        if (len & MOVABLE_SYMBOL_VALUES != 0) == for_file(motions, index).is_empty() {
            return None;
        }
    }
    Some(())
}

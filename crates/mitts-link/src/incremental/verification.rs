/*
 * Mitts Link — Validate input proofs against a regular-file snapshot
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{File, Metadata};
use std::path::Path;

use crate::input_file::{read_file_at, verify_incremental_snapshot};
use crate::object::{nonoverlapping_section_ranges, Object, ObjectRead, SelectedObject};

use super::{
    open_regular, range_io, read_file, shape, symbol_motion, Proof, RangeDigest, State,
    VerificationBudget, Verified, MAX_SINGLE_SNAPSHOT_BYTES,
};

pub(super) fn verify(
    path: &Path,
    index: usize,
    state: &State,
    budget: &VerificationBudget,
    keep_rustc: bool,
    window_patch: Option<usize>,
) -> Option<Verified> {
    let proof = state.files.get(index)?;
    let (mut file, metadata) = open_regular(path)?;
    let witness = proof.shape.as_ref().and_then(|shape| shape.witness);
    if metadata.len() == proof.len as u64
        && witness.is_none_or(|witness| {
            let mut sample = [0; 8];
            read_file_at(&mut file, witness.offset as u64, &mut sample).is_ok()
                && sample == witness.bytes
        })
    {
        if let Some(bytes) = verify_raw(&mut file, &metadata, proof) {
            return Some(Verified {
                bytes: Some(bytes),
                suffixes: None,
                resized: false,
                window_len: None,
                repairs: Vec::new(),
                symbol_deltas: Vec::new(),
            });
        }
    }
    let shape = proof.shape.as_ref()?;
    if metadata.len() > MAX_SINGLE_SNAPSHOT_BYTES {
        return None;
    }
    budget.reserve(metadata.len(), shape.suffixes.len())?;
    let size = usize::try_from(metadata.len()).ok()?;
    let input = match SelectedObject::read(size, keep_rustc, |offset, bytes| {
        read_file_at(&mut file, offset as u64, bytes).map_err(|error| error.to_string())
    })
    .ok()?
    {
        Some(input) => input,
        None => {
            #[cfg(not(unix))]
            {
                use std::io::Seek;
                file.rewind().ok()?;
            }
            ObjectRead::Complete(read_file(&mut file, size)?)
        }
    };
    verify_incremental_snapshot(&file, &metadata).ok()?;
    let object = match &input {
        ObjectRead::Selected(input) => input.parse_for_proof().ok()?,
        ObjectRead::Complete(bytes) => {
            nonoverlapping_section_ranges(bytes)?;
            Object::parse_for_proof(bytes, keep_rustc).ok()?
        }
    };
    shape::verify(
        &object,
        &proof.patches,
        shape,
        state,
        keep_rustc,
        (window_patch, symbol_motion::for_file(&state.motions, index)),
        budget,
    )
}

fn verify_raw(file: &mut File, metadata: &Metadata, proof: &Proof) -> Option<Vec<u8>> {
    let mut updates = Vec::new();
    let update_size = proof
        .patches
        .iter()
        .try_fold(0usize, |size, patch| size.checked_add(patch.len))?;
    updates.try_reserve_exact(update_size).ok()?;
    let mut digest = RangeDigest::new(&proof.patches, Some(&mut updates));
    range_io::visit(
        &proof.reads,
        |offset, bytes| read_file_at(file, offset as u64, bytes),
        |offset, bytes| digest.write(offset, bytes),
    )
    .ok()?;
    let digest = digest.finish()?;
    verify_incremental_snapshot(file, metadata).ok()?;
    (digest == proof.digest).then_some(updates)
}

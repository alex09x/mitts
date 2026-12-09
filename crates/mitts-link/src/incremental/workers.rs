/*
 * Mitts Link — Bounded workers for snapshot and proof reads
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::state::Proof;
use super::state_image::Image;
use crate::workers::parallel;

enum Verification<T> {
    Input(T),
    Image(Vec<u8>),
}

pub(super) fn verify_with_image<T: Send>(
    image: Image,
    proofs: &[Proof],
    verify: impl Fn(usize) -> Option<T> + Sync,
) -> Option<(Vec<u8>, Vec<T>)> {
    const PARALLEL_IMAGE_MIN_BYTES: usize = 512 * 1024;
    if image.len < PARALLEL_IMAGE_MIN_BYTES {
        let inputs = parallel(proofs.len(), |index| read_cost(&proofs[index]), verify)?;
        return Some((image.read_verified()?, inputs));
    }

    // The image takes one of the same bounded slots as the inputs.
    let mut results = parallel(
        proofs.len() + 1,
        |index| proofs.get(index).map_or(image.len, read_cost),
        |index| {
            if index == proofs.len() {
                image.read_verified().map(Verification::Image)
            } else {
                verify(index).map(Verification::Input)
            }
        },
    )?;
    let Verification::Image(image) = results.pop()? else {
        return None;
    };
    let inputs = results
        .into_iter()
        .map(|result| match result {
            Verification::Input(input) => Some(input),
            Verification::Image(_) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some((image, inputs))
}

fn read_cost(proof: &Proof) -> usize {
    // Each read also incurs a syscall even if its range is short.
    const READ_OVERHEAD_BYTES: usize = 2048;
    let bytes = proof
        .reads
        .iter()
        .map(Range::len)
        .fold(0, usize::saturating_add);
    let bytes = if proof
        .shape
        .as_ref()
        .is_some_and(|shape| shape.witness.is_some())
    {
        bytes.max(proof.len)
    } else {
        bytes
    };
    bytes.saturating_add(proof.reads.len().saturating_mul(READ_OVERHEAD_BYTES))
}

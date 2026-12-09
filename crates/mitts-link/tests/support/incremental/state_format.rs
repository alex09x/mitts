/*
 * Mitts Link — Differential tests for layout format changes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;

use super::{assert_reference, entry, incremental, providers, state_file, Temp};

const PREFIX: usize = 48;
const SUMMARY_BYTES: usize = 176;
const MASK_START: usize = 40;
const MASK_END: usize = 104;

#[test]
fn older_summaries_and_a_truncated_padding_mask_never_authorize_reuse() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    assert!(!incremental(&dir, &inputs, &state));
    let path = state_file(&state);
    let current = fs::read(&path).unwrap();
    let proof_len = u64::from_le_bytes(current[8..16].try_into().unwrap()) as usize;
    let (proof, image) = current[PREFIX..].split_at(proof_len);
    let image = &image[32..];
    let summary_end = 8 + SUMMARY_BYTES * inputs.len();
    let mut old_proof = proof[..8].to_vec();
    for summary in proof[8..summary_end].as_chunks::<SUMMARY_BYTES>().0 {
        old_proof.extend_from_slice(&summary[..MASK_START]);
        old_proof.extend_from_slice(&summary[MASK_END..]);
    }
    let suffix_count = u64::from_le_bytes(
        proof[summary_end + 32..summary_end + 40]
            .try_into()
            .unwrap(),
    ) as usize;
    let window = summary_end + 40 + suffix_count * 8;
    assert_eq!(proof[window], 0);
    old_proof.extend_from_slice(&proof[summary_end..window]);
    old_proof.extend_from_slice(&proof[window + 1..]);

    let old = frame(13, &old_proof, image);
    fs::write(&path, &old).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_eq!(fs::read(&path).unwrap(), old);
    assert_reference(&dir, &inputs, 31);

    let truncated = frame(
        current[6],
        &proof[..8 + SUMMARY_BYTES + MASK_END - 1],
        image,
    );
    fs::write(&path, &truncated).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 31);
    assert!(incremental(&dir, &inputs, &state));
}

pub(super) fn frame(version: u8, proof: &[u8], image: &[u8]) -> Vec<u8> {
    let mut state = b"MTLINK\0\0".to_vec();
    state[6] = version;
    state.extend_from_slice(&(proof.len() as u64).to_le_bytes());
    state.extend_from_slice(blake3::hash(image).as_bytes());
    state.extend_from_slice(proof);
    let checksum = blake3::hash(&state);
    state.extend_from_slice(checksum.as_bytes());
    state.extend_from_slice(image);
    state
}

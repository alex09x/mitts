/*
 * Mitts Link — Independent verification of a saved ELF image
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::File;
use std::io::Read;
use std::time::SystemTime;

use crate::input_file::MAX_ARCHIVE_MEMBER_HINTS;
use crate::object::PADDING_MASK_BYTES;

pub(super) const MAGIC: &[u8; 8] = b"MTLINK\x12\0";
pub(super) const MAX_STATE_BYTES: usize = 128 * 1024 * 1024;
pub(super) const ALLOCATION_RECORD_BYTES: usize = 40 + PADDING_MASK_BYTES;
pub(super) const ARCHIVE_HINT_BYTES: usize = 8 + MAX_ARCHIVE_MEMBER_HINTS * 16;
pub(super) const INPUT_SUMMARY_BYTES: usize = ALLOCATION_RECORD_BYTES + ARCHIVE_HINT_BYTES;
pub(super) const MOVABLE_SYMBOL_VALUES: u64 = 1 << 63;

pub(super) const PREFIX_BYTES: usize = 48;
pub(super) const FRAME_BYTES: usize = PREFIX_BYTES + 32;

pub(super) struct Image {
    file: File,
    pub(super) len: usize,
    digest: [u8; 32],
}

pub(crate) struct Frame {
    file: File,
    prefix: [u8; PREFIX_BYTES],
    proof_len: usize,
    image_len: usize,
    early: Vec<u8>,
    modified: Option<SystemTime>,
}

pub(super) fn prefix(proof_len: usize, image: &[u8]) -> [u8; PREFIX_BYTES] {
    let mut prefix = [0; PREFIX_BYTES];
    prefix[..8].copy_from_slice(MAGIC);
    prefix[8..16].copy_from_slice(&(proof_len as u64).to_le_bytes());
    prefix[16..].copy_from_slice(blake3::hash(image).as_bytes());
    prefix
}

pub(super) fn prefix_proof_len(prefix: &[u8; PREFIX_BYTES]) -> Option<usize> {
    if prefix.get(..8)? != MAGIC {
        return None;
    }
    let proof_len = usize::try_from(u64::from_le_bytes(prefix[8..16].try_into().ok()?)).ok()?;
    (48..=MAX_STATE_BYTES - FRAME_BYTES - crate::image::EHDR)
        .contains(&proof_len)
        .then_some(proof_len)
}

pub(super) fn frame_image_len(size: usize, proof_len: usize) -> Option<usize> {
    if size > MAX_STATE_BYTES {
        return None;
    }
    let image_len = size.checked_sub(FRAME_BYTES)?.checked_sub(proof_len)?;
    (image_len >= crate::image::EHDR).then_some(image_len)
}

impl Frame {
    pub(super) fn open(mut file: File) -> Option<Self> {
        let metadata = file.metadata().ok()?;
        let size = usize::try_from(metadata.len()).ok()?;
        if !(FRAME_BYTES..=MAX_STATE_BYTES).contains(&size) {
            return None;
        }
        let mut prefix = [0; PREFIX_BYTES];
        file.read_exact(&mut prefix).ok()?;
        let proof_len = prefix_proof_len(&prefix)?;
        let image_len = frame_image_len(size, proof_len)?;
        Some(Self {
            file,
            prefix,
            proof_len,
            image_len,
            early: Vec::new(),
            modified: metadata.modified().ok(),
        })
    }

    pub(super) fn modified(&self) -> Option<SystemTime> {
        self.modified
    }

    pub(crate) fn len(&self) -> usize {
        FRAME_BYTES + self.proof_len + self.image_len
    }

    pub(super) fn input_summaries(&mut self, files: usize) -> Option<&[[u8; INPUT_SUMMARY_BYTES]]> {
        let size = files.checked_mul(INPUT_SUMMARY_BYTES)?.checked_add(8)?;
        if size > self.proof_len {
            return None;
        }
        if self.early.is_empty() {
            let mut early = Vec::new();
            early.try_reserve_exact(size).ok()?;
            early.resize(size, 0);
            self.file.read_exact(&mut early).ok()?;
            self.early = early;
        }
        if self.early.len() != size {
            return None;
        }
        let (count, summary) = self.early.split_first_chunk::<8>()?;
        if u64::from_le_bytes(*count) != files as u64 {
            return None;
        }
        // This prefix can reject reuse. A hit still checks the full checksum.
        Some(summary.as_chunks::<INPUT_SUMMARY_BYTES>().0)
    }

    pub(super) fn read_proofs(mut self) -> Option<(Vec<u8>, Image)> {
        let mut proofs = std::mem::take(&mut self.early);
        let remaining = self.proof_len.checked_sub(proofs.len())?;
        proofs.try_reserve_exact(remaining).ok()?;
        (&mut self.file)
            .take(remaining as u64)
            .read_to_end(&mut proofs)
            .ok()?;
        if proofs.len() != self.proof_len {
            return None;
        }
        let mut checksum = [0; 32];
        self.file.read_exact(&mut checksum).ok()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(&self.prefix);
        hasher.update(&proofs);
        if hasher.finalize().as_bytes() != &checksum {
            return None;
        }
        let digest = self.prefix[16..].try_into().ok()?;
        Some((
            proofs,
            Image {
                file: self.file,
                len: self.image_len,
                digest,
            },
        ))
    }
}

impl Image {
    pub(super) fn read_verified(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(self.len + 1).ok()?;
        (&self.file)
            .take(self.len as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() != self.len || blake3::hash(&bytes).as_bytes() != &self.digest {
            return None;
        }
        Some(bytes)
    }
}

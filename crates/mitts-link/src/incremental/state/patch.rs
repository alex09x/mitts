/*
 * Mitts Link — Serialized incremental patch entries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{push_size, Patch, Proof, Reader};
use crate::image::PaddingBounds;
use crate::unwind::FrameCode;

pub(super) const BYTES: usize = 32;

pub(super) fn read(reader: &mut Reader<'_>) -> Option<Patch> {
    let source = reader.size()?;
    let output = reader.size()?;
    let len = reader.size()?;
    let bound_or_section = u32::from_le_bytes(reader.take()?);
    let capacity = u32::from_le_bytes(reader.take()?);
    if len == 0 && capacity == 0 {
        return None;
    }
    // An FDE length has a fixed width, so it can use the bound field for its
    // code section. A genuinely resizable patch always has nonzero capacity.
    let (padding, fde_code_section) = if capacity == 0 {
        let section = FrameCode::from_word(bound_or_section);
        if bound_or_section != 0 && (section.is_none() || len != 4) {
            return None;
        }
        (PaddingBounds::default(), section)
    } else {
        let bounds = PaddingBounds {
            minimum: bound_or_section,
            capacity,
        };
        if !bounds.allows(len) {
            return None;
        }
        (bounds, None)
    };
    Some(Patch {
        source,
        output,
        len,
        padding,
        fde_code_section,
    })
}

pub(super) fn write(bytes: &mut Vec<u8>, patch: &Patch) {
    push_size(bytes, patch.source);
    push_size(bytes, patch.output);
    push_size(bytes, patch.len);
    let bound_or_section = patch
        .fde_code_section
        .map_or(patch.padding.minimum, FrameCode::word);
    bytes.extend_from_slice(&bound_or_section.to_le_bytes());
    bytes.extend_from_slice(&patch.padding.capacity.to_le_bytes());
}

pub(super) fn digest_frame_size(files: &[Proof]) -> Option<(usize, usize)> {
    let count = files
        .iter()
        .filter(|file| {
            file.shape
                .as_ref()
                .is_some_and(|shape| shape.patch_digest.is_some())
        })
        .count();
    let bytes = if count == 0 {
        0
    } else {
        count.checked_mul(40)?.checked_add(8)?
    };
    Some((count, bytes))
}

pub(super) fn write_digests(bytes: &mut Vec<u8>, files: &[Proof], count: usize) {
    if count == 0 {
        return;
    }
    push_size(bytes, count);
    for (file, proof) in files.iter().enumerate() {
        if let Some(digest) = proof.shape.as_ref().and_then(|shape| shape.patch_digest) {
            push_size(bytes, file);
            bytes.extend_from_slice(&digest);
        }
    }
}

pub(super) fn read_digests(reader: &mut Reader<'_>, files: &mut [Proof]) -> Option<()> {
    if reader.0.is_empty() {
        return Some(());
    }
    let count = reader.size()?;
    if count == 0 || count > files.len() || count > reader.0.len() / 40 {
        return None;
    }
    let mut previous = None;
    for _ in 0..count {
        let index = reader.size()?;
        if previous.is_some_and(|last| index <= last) {
            return None;
        }
        files.get_mut(index)?.shape.as_mut()?.patch_digest = Some(reader.take()?);
        previous = Some(index);
    }
    Some(())
}

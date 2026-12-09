/*
 * Mitts Link — Serialized bounds for a movable section window
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{push_size, reserve, OutputRange, Proof, Reader};
use crate::incremental::{Patch, Window};

pub(super) fn output_range(
    window: Option<&Window>,
    patch: &Patch,
    image_len: usize,
) -> Option<OutputRange> {
    if let Some(window) = window {
        return if window.valid(patch, image_len) {
            OutputRange::new(patch.output, window.anchor)
        } else {
            None
        };
    }
    OutputRange::new(patch.output, patch.output.checked_add(patch.capacity())?)
}

pub(super) fn size(window: Option<&Window>) -> Option<usize> {
    window.map_or(Some(1), |window| {
        65usize.checked_add(window.references.len().checked_mul(8)?)
    })
}

pub(super) fn decoded_bytes(window: Option<&Window>) -> Option<usize> {
    window.map_or(Some(0), |window| {
        window.references.len().checked_mul(size_of::<usize>())
    })
}

pub(super) fn extra_writes(window: Option<&Window>, files: &[Proof]) -> Option<usize> {
    window.map_or(Some(0), |window| {
        let patch = files.get(window.file)?.patches.get(window.patch)?;
        // The patch budget already counts the first section. Count the most
        // bytes a resize can move or clear after it, plus the reference writes.
        let after_section = patch.output.checked_add(patch.padding.minimum as usize)?;
        window
            .anchor
            .checked_sub(after_section)?
            .checked_add(window.references.len().checked_mul(4)?)
    })
}

pub(super) fn write(bytes: &mut Vec<u8>, window: Option<&Window>) {
    let Some(window) = window else {
        bytes.push(0);
        return;
    };
    bytes.push(1);
    for value in [
        window.file,
        window.patch,
        window.moved,
        window.moved_len,
        window.moved_align,
        window.anchor,
        window.anchor_align,
        window.references.len(),
    ] {
        push_size(bytes, value);
    }
    for &reference in &window.references {
        push_size(bytes, reference);
    }
}

pub(super) fn read(reader: &mut Reader<'_>, budget: &mut usize) -> Option<Option<Window>> {
    match reader.take::<1>()? {
        [0] => return Some(None),
        [1] => {}
        _ => return None,
    }
    let mut window = Window {
        file: reader.size()?,
        patch: reader.size()?,
        moved: reader.size()?,
        moved_len: reader.size()?,
        moved_align: reader.size()?,
        anchor: reader.size()?,
        anchor_align: reader.size()?,
        references: Vec::new(),
    };
    let count = reader.size()?;
    if count > reader.0.len() / 8 {
        return None;
    }
    reserve(&mut window.references, count, budget)?;
    for _ in 0..count {
        window.references.push(reader.size()?);
    }
    Some(Some(window))
}

pub(super) fn validate_references(
    window: &Window,
    files: &[Proof],
    outputs: &[OutputRange],
    image_len: usize,
) -> Option<()> {
    let mut last = 0;
    for &start in &window.references {
        let end = start.checked_add(4)?;
        if start < last || end > image_len {
            return None;
        }
        let next = outputs.partition_point(|range| range.end() <= start);
        if outputs.get(next).is_some_and(|range| range.start() < end) {
            return None;
        }
        last = end;
    }
    window.references_have_proof(files).then_some(())
}

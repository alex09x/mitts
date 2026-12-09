/*
 * Mitts Link — Saved aligned section windows and their PC-relative writes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::state::Proof;
use super::{Patch, State, Verified};

pub(crate) struct Window {
    pub(super) file: usize,
    pub(super) patch: usize,
    pub(super) moved: usize,
    pub(super) moved_len: usize,
    pub(super) moved_align: usize,
    pub(super) anchor: usize,
    pub(super) anchor_align: usize,
    pub(super) references: Vec<usize>,
}

pub(super) fn apply_updates(image: &mut [u8], state: &State, updates: &[Verified]) -> Option<()> {
    let window_len = if let Some(window) = &state.window {
        let patch = &state.files[window.file].patches[window.patch];
        let len = updates[window.file].window_len.unwrap_or(patch.len);
        if len != patch.len && updates.iter().any(|update| !update.repairs.is_empty()) {
            return None;
        }
        window.reflow(image, patch, len)?;
        Some(len)
    } else {
        None
    };
    for (file, (data, proof)) in updates.iter().zip(&state.files).enumerate() {
        let Some(bytes) = &data.bytes else { continue };
        let mut start = 0;
        for (index, patch) in proof.patches.iter().enumerate() {
            let width = if data.resized {
                patch.capacity()
            } else {
                patch.len
            };
            let copy = if state
                .window
                .as_ref()
                .is_some_and(|window| window.selects(file, index))
            {
                window_len?
            } else {
                width
            };
            let dest = &mut image[patch.output..patch.output + copy];
            if patch.fde_code_section.is_some_and(|frame| frame.dead()) {
                if dest != [0; 4] {
                    return None;
                }
            } else {
                dest.copy_from_slice(&bytes[start..start + copy]);
            }
            start += width;
        }
    }
    Some(())
}

impl Window {
    pub(super) fn references_have_proof(&self, files: &[Proof]) -> bool {
        if self.references.is_empty() {
            return true;
        }
        let mut proved = 0;
        for file in files {
            let Some(shape) = &file.shape else { continue };
            for (patches, locations) in file.patches.windows(2).zip(shape.locations.windows(2)) {
                let left = &patches[0];
                let right = &patches[1];
                let Some(site) = left.output.checked_add(left.len) else {
                    return false;
                };
                // Each reference occupies an isolated word between two
                // input-backed pieces of the same section.
                if left.padding.capacity == 0
                    && locations[0].section == locations[1].section
                    && site.checked_add(4) == Some(right.output)
                    && left
                        .source
                        .checked_add(left.len)
                        .and_then(|end| end.checked_add(4))
                        == Some(right.source)
                    && self.references.binary_search(&site).is_ok()
                {
                    proved += 1;
                }
            }
        }
        proved == self.references.len()
    }

    pub(super) fn selects(&self, file: usize, patch: usize) -> bool {
        (self.file, self.patch) == (file, patch)
    }

    fn moved_offset(&self, patch: &Patch, len: usize) -> Option<usize> {
        let end = patch.output.checked_add(len)?;
        let moved = align(end, self.moved_align)?;
        let anchor = align(moved.checked_add(self.moved_len)?, self.anchor_align)?;
        (anchor == self.anchor).then_some(moved)
    }

    pub(super) fn valid(&self, patch: &Patch, image_len: usize) -> bool {
        patch.padding.capacity != 0
            && patch.fde_code_section.is_none()
            && self.anchor <= image_len
            && self.moved_len != 0
            && self.moved_offset(patch, patch.len) == Some(self.moved)
            && self.moved_offset(patch, patch.capacity()).is_some()
            && self
                .moved_offset(patch, patch.padding.minimum as usize)
                .is_some()
    }

    pub(super) fn reflow(&self, image: &mut [u8], patch: &Patch, len: usize) -> Option<()> {
        let moved = self.moved_offset(patch, len)?;
        if len == patch.len {
            return Some(());
        }
        let delta = i64::try_from(moved).ok()? - i64::try_from(self.moved).ok()?;
        image.copy_within(self.moved..self.moved + self.moved_len, moved);
        image[patch.output + len..moved].fill(0);
        image[moved + self.moved_len..self.anchor].fill(0);
        for &offset in &self.references {
            let bytes = image.get_mut(offset..offset.checked_add(4)?)?;
            let old = i32::from_le_bytes(bytes.try_into().ok()?);
            let changed = i32::try_from(i64::from(old).checked_add(delta)?).ok()?;
            bytes.copy_from_slice(&changed.to_le_bytes());
        }
        Some(())
    }
}

fn align(value: usize, alignment: usize) -> Option<usize> {
    if alignment > 4096 || !alignment.is_power_of_two() {
        return None;
    }
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
}

/*
 * Mitts Link — Semantic proofs for rebuilt relocatable objects
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::object::{
    nonoverlapping_section_ranges, saved_allocation_sizes, Object, PaddingMask, PROOF_NAME_BYTES,
};

use super::repair::{self, Plan};
use super::{DeadSection, Patch, State, Verified};
mod budget;
mod fingerprint;
mod hash;
mod padding;
mod probe;
use super::symbol_motion::{displacements, SymbolMotion};
pub(super) use budget::VerificationBudget;
use fingerprint::fingerprint;
pub(super) use fingerprint::ShapeRules;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Location {
    pub(super) section: usize,
    pub(super) offset: usize,
}

pub(super) struct Shape {
    pub(super) digest: [u8; 32],
    pub(super) patch_digest: Option<[u8; 32]>,
    pub(super) allocation_sizes: [u8; 32],
    pub(super) padding_mask: PaddingMask,
    pub(super) suffixes: Vec<u64>,
    pub(super) locations: Vec<Location>,
    pub(super) witness: Option<Witness>,
    pub(super) repairs: Vec<Plan>,
    pub(super) dead: Vec<DeadSection>,
}

#[derive(Clone, Copy)]
pub(super) struct Witness {
    pub(super) offset: usize,
    pub(super) bytes: [u8; 8],
}

pub(super) fn capture(
    bytes: &[u8],
    patches: &[Patch],
    rules: ShapeRules<'_>,
    parsed: Option<&Object<'_>>,
    allow_repairs: bool,
) -> Option<Shape> {
    let ShapeRules {
        dead,
        protected,
        motions,
        keep_rustc,
    } = rules;
    let ranges = nonoverlapping_section_ranges(bytes)?;
    let raw;
    let object = match parsed {
        Some(object) => {
            // Match the proof parser's budget, including non-allocated section names.
            object
                .sections
                .iter()
                .map(|section| section.name)
                .chain(object.symbols.iter().map(|symbol| symbol.name))
                .try_fold(PROOF_NAME_BYTES, |left, name| {
                    left.checked_sub(name.len().checked_add(1)?)
                })?;
            object
        }
        None => {
            raw = Object::parse_for_proof(bytes, keep_rustc).ok()?;
            &raw
        }
    };
    let locations = if patches.is_empty() {
        Vec::new()
    } else {
        probe::patch_locations(&ranges, patches)?
    };
    let repairs = if allow_repairs {
        repair::capture(object, patches, &locations).unwrap_or_default()
    } else {
        Vec::new()
    };
    let (digest, suffixes, _) = fingerprint(object, patches, &locations, &repairs, rules)?;
    let padding_mask = PaddingMask::for_sections(
        locations
            .iter()
            .zip(patches)
            .filter_map(|(at, patch)| (patch.padding.capacity != 0).then_some(at.section))
            .chain(dead.iter().map(|entry| entry.section)),
    );
    let mut dead_sections = Vec::new();
    dead_sections.try_reserve_exact(dead.len()).ok()?;
    dead_sections.extend_from_slice(dead);
    Some(Shape {
        digest,
        patch_digest: (patches.len() >= PATCH_DIGEST_MIN_COUNT)
            .then(|| {
                patch_digest(
                    patches
                        .iter()
                        .map(|patch| bytes.get(patch.source..patch.source.checked_add(patch.len)?)),
                )
            })
            .flatten(),
        allocation_sizes: saved_allocation_sizes(bytes, &padding_mask, motions.is_empty())?,
        padding_mask,
        witness: if suffixes.is_empty() {
            None
        } else {
            probe::witness(bytes, object, protected)
        },
        suffixes,
        locations,
        repairs,
        dead: dead_sections,
    })
}

pub(super) fn verify(
    object: &Object<'_>,
    patches: &[Patch],
    shape: &Shape,
    state: &State,
    keep_rustc: bool,
    (window_patch, motions): (Option<usize>, &[SymbolMotion]),
    budget: &VerificationBudget,
) -> Option<Verified> {
    let (digest, suffixes, resized) = fingerprint(
        object,
        patches,
        &shape.locations,
        &shape.repairs,
        ShapeRules {
            dead: &shape.dead,
            protected: &state.protected,
            motions,
            keep_rustc,
        },
    )?;
    if digest != shape.digest || suffixes.len() != shape.suffixes.len() {
        return None;
    }
    let window_len = if let Some(index) = window_patch {
        let at = shape.locations.get(index)?;
        Some(
            object
                .sections
                .get(at.section)?
                .data
                .len()
                .checked_sub(at.offset)?,
        )
    } else {
        None
    };
    Some(Verified {
        bytes: collect_updates(object, patches, shape, resized)?,
        suffixes: Some(suffixes),
        resized,
        window_len,
        repairs: repair::updates(object, &shape.repairs, &state.proof_bytes, budget)?,
        symbol_deltas: displacements(object, motions)?,
    })
}

const PATCH_DIGEST_MIN_COUNT: usize = 128;

fn patch_digest<'a>(chunks: impl Iterator<Item = Option<&'a [u8]>>) -> Option<[u8; 32]> {
    let mut hash = hash::BufferedHash::new();
    for chunk in chunks {
        hash.update(chunk?);
    }
    Some(hash.finish())
}

fn collect_updates(
    object: &Object<'_>,
    patches: &[Patch],
    shape: &Shape,
    resized: bool,
) -> Option<Option<Vec<u8>>> {
    let ranges = || patches.iter().zip(&shape.locations);
    if !resized {
        if let Some(previous) = shape.patch_digest {
            let digest = patch_digest(ranges().map(|(patch, at)| {
                object
                    .sections
                    .get(at.section)?
                    .data
                    .get(at.offset..at.offset.checked_add(patch.len)?)
            }))?;
            if digest == previous {
                return Some(None);
            }
        }
    }
    let mut updates = Vec::new();
    let size = patches.iter().try_fold(0usize, |size, patch| {
        size.checked_add(if resized { patch.capacity() } else { patch.len })
    })?;
    updates.try_reserve_exact(size).ok()?;
    for (patch, at) in ranges() {
        let data = object.sections.get(at.section)?.data;
        if resized && patch.padding.capacity != 0 {
            let tail = data.get(at.offset..)?;
            updates.extend_from_slice(tail);
            let fill = patch.capacity().checked_sub(tail.len())?;
            updates.resize(updates.len().checked_add(fill)?, 0);
        } else {
            updates.extend_from_slice(data.get(at.offset..at.offset.checked_add(patch.len)?)?);
        }
    }
    Some(Some(updates))
}

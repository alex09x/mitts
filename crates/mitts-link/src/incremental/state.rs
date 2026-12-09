/*
 * Mitts Link — Integrity-checked on-disk layout state
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use crate::object::PaddingMask;

mod output;
mod patch;
mod reader;
mod repair;
mod summary;
mod symbol_motion;
mod window;
use super::names::MAX_SUFFIXES;
use super::shape::{Location, Shape, Witness};
use super::state_image::{
    self, Frame, Image, ALLOCATION_RECORD_BYTES, FRAME_BYTES, INPUT_SUMMARY_BYTES, MAX_STATE_BYTES,
    MOVABLE_SYMBOL_VALUES,
};
use super::symbol_motion::SymbolMotion;
use super::{DeadSection, Patch, Verified, Window};
use output::OutputRange;
use reader::{reserve, Reader};

const MAX_UPDATE_BYTES: usize = 64 * 1024 * 1024;
type DigestBytes = [u8; 32];

pub(super) struct Proof {
    pub(super) len: usize,
    pub(super) digest: DigestBytes,
    pub(super) patches: Vec<Patch>,
    pub(super) relocatable: bool,
    pub(super) reads: Vec<Range<usize>>,
    pub(super) shape: Option<Shape>,
    pub(super) member_hints: Vec<Range<usize>>,
}

pub(super) struct State {
    pub(super) invocation: DigestBytes,
    pub(super) files: Vec<Proof>,
    pub(super) protected: Vec<u64>,
    pub(super) window: Option<Window>,
    pub(super) motions: Vec<SymbolMotion>,
    pub(super) proof_bytes: Vec<u8>,
    outputs: Vec<OutputRange>,
    budget: usize,
}

impl State {
    pub(super) fn validate_repairs(&self, image_len: usize, updates: &[Verified]) -> Option<()> {
        let mut budget = self.budget;
        repair::validate(&self.files, updates, &self.outputs, image_len, &mut budget)
    }

    pub(super) fn read(frame: Frame, expected_files: usize) -> Option<(Self, Image)> {
        let (proofs, image) = frame.read_proofs()?;
        let used = proofs.capacity().checked_add(image.len + FRAME_BYTES + 1)?;
        let budget = MAX_STATE_BYTES.checked_sub(used)?;
        let mut state = Self::decode(&proofs, image.len, expected_files, budget)?;
        if state.files.iter().any(|file| {
            file.shape
                .as_ref()
                .is_some_and(|shape| !shape.repairs.is_empty())
        }) {
            state.proof_bytes = proofs;
        }
        Some((state, image))
    }

    fn decode(
        proofs: &[u8],
        image_len: usize,
        expected_files: usize,
        mut budget: usize,
    ) -> Option<Self> {
        let mut reader = Reader(proofs);
        if reader.size()? != expected_files {
            return None;
        }
        let (allocations, body) = reader
            .0
            .split_at_checked(expected_files.checked_mul(INPUT_SUMMARY_BYTES)?)?;
        reader.0 = body;
        let invocation = reader.take::<32>()?;
        let protected = reader.suffixes(&mut budget)?;
        let window = window::read(&mut reader, &mut budget)?;
        if protected.windows(2).any(|pair| pair[0] >= pair[1]) {
            return None;
        }
        let mut files = Vec::new();
        reserve(&mut files, expected_files, &mut budget)?;
        let mut outputs = Vec::new();
        let mut update_bytes = 0usize;
        for (file, summary) in allocations
            .as_chunks::<INPUT_SUMMARY_BYTES>()
            .0
            .iter()
            .enumerate()
        {
            let (allocation, _) = summary.split_first_chunk::<ALLOCATION_RECORD_BYTES>()?;
            let (allocation_len, allocation) = allocation.split_first_chunk::<8>()?;
            let (allocation_sizes, padding_mask) = allocation.split_first_chunk::<32>()?;
            let allocation_len = u64::from_le_bytes(*allocation_len) & !MOVABLE_SYMBOL_VALUES;
            let len = reader.size()?;
            let digest = reader.take::<32>()?;
            let relocatable = match reader.take::<1>()? {
                [0] => false,
                [1] => true,
                _ => return None,
            };
            let reads = reader.ranges(len, &mut budget)?;
            let count = reader.size()?;
            if count > reader.0.len() / patch::BYTES {
                return None;
            }
            if count != 0 && reads.windows(2).any(|pair| pair[0].end > pair[1].start) {
                return None;
            }
            let mut patches = Vec::new();
            reserve(&mut patches, count, &mut budget)?;
            reserve(&mut outputs, count, &mut budget)?;
            let mut source_end = 0;
            let mut observed = reads.iter().peekable();
            for index in 0..count {
                let patch = patch::read(&mut reader)?;
                if patch.source < source_end {
                    return None;
                }
                update_bytes = update_bytes.checked_add(patch.capacity())?;
                if update_bytes > MAX_UPDATE_BYTES {
                    return None;
                }
                source_end = patch.source.checked_add(patch.len)?;
                if source_end > len {
                    return None;
                }
                while observed.peek().is_some_and(|read| read.end <= patch.source) {
                    observed.next();
                }
                if patch.len != 0
                    && observed
                        .peek()
                        .is_none_or(|read| read.start > patch.source || read.end < source_end)
                {
                    return None;
                }
                let applies = window.as_ref().filter(|window| window.selects(file, index));
                outputs.push(window::output_range(applies, &patch, image_len)?);
                patches.push(patch);
            }
            let shape = match reader.take::<1>()? {
                [0] if allocation_len == 0 => None,
                [tag @ 1..=4] if relocatable && allocation_len == len as u64 => {
                    let digest = reader.take::<32>()?;
                    let suffixes = reader.suffixes(&mut budget)?;
                    let witness = match reader.take::<1>()? {
                        [0] => None,
                        [1] => {
                            let offset = reader.size()?;
                            if offset.checked_add(8)? > len {
                                return None;
                            }
                            Some(Witness {
                                offset,
                                bytes: reader.take::<8>()?,
                            })
                        }
                        _ => return None,
                    };
                    if count > reader.0.len() / 16 {
                        return None;
                    }
                    let mut locations = Vec::new();
                    reserve(&mut locations, count, &mut budget)?;
                    for _ in 0..count {
                        locations.push(Location {
                            section: reader.size()?,
                            offset: reader.size()?,
                        });
                    }
                    Some(Shape {
                        digest,
                        patch_digest: None,
                        allocation_sizes: *allocation_sizes,
                        padding_mask: PaddingMask(padding_mask.try_into().ok()?),
                        suffixes,
                        locations,
                        witness,
                        repairs: if tag == 2 || tag == 4 {
                            repair::read(&mut reader, proofs.len(), &mut budget)?
                        } else {
                            Vec::new()
                        },
                        dead: if tag >= 3 {
                            reader.dead_sections(&mut budget)?
                        } else {
                            Vec::new()
                        },
                    })
                }
                _ => return None,
            };
            files.push(Proof {
                len,
                digest,
                patches,
                relocatable,
                reads,
                shape,
                member_hints: Vec::new(),
            });
        }
        outputs.sort_unstable();
        if let Some(window) = &window {
            window::validate_references(window, &files, &outputs, image_len)?;
        }
        let motions = symbol_motion::read(&mut reader, &files, &outputs, image_len, &mut budget)?;
        summary::validate_movements(allocations, &motions, window.is_some())?;
        patch::read_digests(&mut reader, &mut files)?;
        if !reader.0.is_empty()
            || outputs.last().is_some_and(|range| range.end() > image_len)
            || outputs
                .windows(2)
                .any(|pair| pair[0].end() > pair[1].start())
            || files.iter().any(|file| file.shape.is_some())
                && files
                    .iter()
                    .any(|file| file.relocatable && file.shape.is_none())
        {
            return None;
        }
        let update_bytes = update_bytes
            .checked_add(window::extra_writes(window.as_ref(), &files)?)?
            .checked_add(repair::output_bytes(&files)?)?;
        if update_bytes > MAX_UPDATE_BYTES {
            return None;
        }
        Some(Self {
            invocation,
            files,
            protected,
            window,
            motions,
            proof_bytes: Vec::new(),
            outputs,
            budget,
        })
    }
}

pub(super) fn encode(
    invocation: DigestBytes,
    files: &[Proof],
    protected: &[u64],
    image: &[u8],
    window: Option<&Window>,
    motions: &[SymbolMotion],
) -> Option<Vec<u8>> {
    let (digests, digest_bytes) = patch::digest_frame_size(files)?;
    let base = image
        .len()
        .checked_add(FRAME_BYTES + 32 + 8 + 8)?
        .checked_add(digest_bytes)?
        .checked_add(symbol_motion::encoded_bytes(motions)?)?
        .checked_add(window::size(window)?)?
        .checked_add(files.len().checked_mul(INPUT_SUMMARY_BYTES)?)?
        .checked_add(protected.len().checked_mul(8)?)?;
    let size = files.iter().try_fold(base, |size, file| {
        let size = size
            .checked_add(8 + 32 + 1 + 8 + 8 + 1)?
            .checked_add(file.patches.len().checked_mul(patch::BYTES)?)?
            .checked_add(file.reads.len().checked_mul(16)?)?;
        match &file.shape {
            Some(shape) => size
                .checked_add(32 + 8 + 1 + if shape.witness.is_some() { 16 } else { 0 })?
                .checked_add(shape.suffixes.len().checked_mul(8)?)?
                .checked_add(shape.locations.len().checked_mul(16)?)?
                .checked_add(repair::encoded_bytes(&shape.repairs)?)?
                .checked_add(if shape.dead.is_empty() {
                    0
                } else {
                    8 + shape.dead.len().checked_mul(16)?
                }),
            None => Some(size),
        }
    })?;
    let update_bytes = files
        .iter()
        .flat_map(|file| &file.patches)
        .try_fold(window::extra_writes(window, files)?, |sum, patch| {
            sum.checked_add(patch.capacity())
        })?;
    let update_bytes = update_bytes.checked_add(repair::output_bytes(files)?)?;
    let decoded = files.iter().try_fold(
        size.checked_add(1)?
            .checked_add(symbol_motion::decoded_bytes(motions)?)?
            .checked_add(window::decoded_bytes(window)?)?
            .checked_add(protected.len().checked_mul(std::mem::size_of::<u64>())?)?
            .checked_add(files.len().checked_mul(std::mem::size_of::<Proof>())?)?,
        |used, file| {
            let used = used
                .checked_add(
                    file.reads
                        .len()
                        .checked_mul(std::mem::size_of::<Range<usize>>())?,
                )?
                .checked_add(file.patches.len().checked_mul(
                    std::mem::size_of::<Patch>() + std::mem::size_of::<OutputRange>(),
                )?)?;
            match &file.shape {
                Some(shape) => used
                    .checked_add(
                        shape
                            .suffixes
                            .len()
                            .checked_mul(std::mem::size_of::<u64>())?,
                    )?
                    .checked_add(
                        shape
                            .locations
                            .len()
                            .checked_mul(std::mem::size_of::<Location>())?,
                    )?
                    .checked_add(repair::decoded_bytes(&shape.repairs)?)?
                    .checked_add(shape.dead.len().checked_mul(size_of::<DeadSection>())?),
                None => Some(used),
            }
        },
    )?;
    if decoded > MAX_STATE_BYTES || update_bytes > MAX_UPDATE_BYTES {
        return None;
    }
    let header_len = size - image.len(); // The existing output buffer follows this header.
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(header_len).ok()?;
    bytes.extend_from_slice(&state_image::prefix(header_len - FRAME_BYTES, image));
    summary::write(&mut bytes, files, motions);
    bytes.extend_from_slice(&invocation);
    summary::write_suffixes(&mut bytes, protected);
    window::write(&mut bytes, window);
    for file in files {
        push_size(&mut bytes, file.len);
        bytes.extend_from_slice(&file.digest);
        bytes.push(u8::from(file.relocatable));
        push_size(&mut bytes, file.reads.len());
        for read in &file.reads {
            push_size(&mut bytes, read.start);
            push_size(&mut bytes, read.end);
        }
        push_size(&mut bytes, file.patches.len());
        for patch in &file.patches {
            patch::write(&mut bytes, patch);
        }
        if let Some(shape) = &file.shape {
            bytes.push(
                1 + u8::from(!shape.repairs.is_empty()) + 2 * u8::from(!shape.dead.is_empty()),
            );
            bytes.extend_from_slice(&shape.digest);
            summary::write_suffixes(&mut bytes, &shape.suffixes);
            bytes.push(u8::from(shape.witness.is_some()));
            if let Some(witness) = shape.witness {
                push_size(&mut bytes, witness.offset);
                bytes.extend_from_slice(&witness.bytes);
            }
            for location in &shape.locations {
                push_size(&mut bytes, location.section);
                push_size(&mut bytes, location.offset);
            }
            repair::write(&mut bytes, &shape.repairs)?;
            if !shape.dead.is_empty() {
                push_size(&mut bytes, shape.dead.len());
                for entry in &shape.dead {
                    push_size(&mut bytes, entry.section);
                    bytes.extend_from_slice(&entry.minimum.to_le_bytes());
                }
            }
        } else {
            bytes.push(0);
        }
    }
    symbol_motion::write(&mut bytes, motions);
    patch::write_digests(&mut bytes, files, digests);
    let checksum = blake3::hash(&bytes);
    bytes.extend_from_slice(checksum.as_bytes());
    Some(bytes)
}

fn push_size(bytes: &mut Vec<u8>, size: usize) {
    bytes.extend_from_slice(&(size as u64).to_le_bytes());
}

/*
 * Mitts Link — Recording input proofs after a full link
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::object::Object;
use crate::options::Options;
use crate::workers::parallel;

use super::invocation::fingerprint;
use super::range_io::coalesce;
use super::shape::{self, Shape, ShapeRules};
use super::state::{self, Proof};
use super::symbol_motion::{for_file, SymbolMotion};
use super::{DeadSection, Layout, RangeDigest};

struct SnapshotProof {
    digest: [u8; 32],
    shape: Option<Shape>,
}

pub fn record(options: &Options, layout: Layout<'_>, image: &[u8]) -> Option<Vec<u8>> {
    let Layout {
        patches,
        protected_suffixes,
        standalone,
        dead_sections,
        mut window,
        mut motions,
    } = layout;
    let inputs = &options.inputs.files;
    if inputs.len() != patches.len() {
        return None;
    }

    let keep_rustc = options.shared.is_some();
    let mut proofs = Vec::with_capacity(inputs.len());
    let mut snapshots = Vec::new();
    // Collect the archive transcripts and snapshot ranges before passing
    // immutable data to the workers.
    for (input, patches) in inputs.iter().zip(patches) {
        let proof = if let Some(archive) = input.archive_proof() {
            Proof {
                len: archive.len,
                digest: archive.digest,
                reads: archive.reads,
                patches: Vec::new(),
                relocatable: false,
                shape: None,
                member_hints: archive.member_hints,
            }
        } else {
            let bytes = input.snapshot()?;
            let reads = input.snapshot_reads(keep_rustc);
            if !input.recording_valid() {
                return None;
            }
            snapshots.push((proofs.len(), bytes));
            Proof {
                len: bytes.len(),
                digest: [0; 32],
                reads: coalesce(reads.unwrap_or_else(|| std::iter::once(0..bytes.len()).collect())),
                patches,
                relocatable: bytes.starts_with(b"\x7fELF\x02\x01\x01")
                    && bytes.get(16..18) == Some(&[1, 0]),
                shape: None,
                member_hints: Vec::new(),
            }
        };
        proofs.push(proof);
    }
    let capture = |index: usize| {
        let (file, bytes) = snapshots[index];
        capture(
            bytes,
            &proofs[file],
            protected_suffixes.as_deref(),
            keep_rustc,
            standalone.get(file).and_then(Option::as_ref),
            dead_sections
                .get(file)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            for_file(&motions, file),
        )
    };
    let sizes = snapshots.iter().map(|(_, bytes)| bytes.len());
    let independent_bytes = sizes.clone().sum::<usize>() - sizes.max().unwrap_or_default();
    const PARALLEL_CAPTURE_MIN_BYTES: usize = 256 * 1024;
    let captured = if independent_bytes >= PARALLEL_CAPTURE_MIN_BYTES {
        parallel(snapshots.len(), |index| snapshots[index].1.len(), capture)?
    } else {
        (0..snapshots.len())
            .map(capture)
            .collect::<Option<Vec<_>>>()?
    };
    for (&(index, _), captured) in snapshots.iter().zip(captured) {
        proofs[index].digest = captured.digest;
        proofs[index].shape = captured.shape;
    }

    let protected = if proofs
        .iter()
        .any(|proof| proof.relocatable && proof.shape.is_none())
        || window
            .as_ref()
            .is_some_and(|window| !window.references_have_proof(&proofs))
    {
        // Replaying a changed shape needs proofs for every relocatable input.
        if let Some(window) = window.take() {
            // The raw digest excludes only the original patch bytes.
            proofs[window.file].patches[window.patch].padding = Default::default();
        }
        for proof in &mut proofs {
            proof.shape = None;
        }
        motions.clear();
        Vec::new()
    } else {
        protected_suffixes.unwrap_or_default()
    };
    let invocation = fingerprint(options, &proofs)?;
    let header = state::encode(
        invocation,
        &proofs,
        &protected,
        image,
        window.as_ref(),
        &motions,
    );
    let has_repairs = |proof: &Proof| {
        proof
            .shape
            .as_ref()
            .is_some_and(|shape| !shape.repairs.is_empty())
    };
    if header.is_some() || (motions.is_empty() && !proofs.iter().any(has_repairs)) {
        return header;
    }
    // If optional replay data makes the frame too large, keep the ordinary layout.
    for (file, bytes) in snapshots {
        let proof = &mut proofs[file];
        if has_repairs(proof) || !for_file(&motions, file).is_empty() {
            let parsed = standalone.get(file).and_then(Option::as_ref);
            let dead = dead_sections
                .get(file)
                .map(Vec::as_slice)
                .unwrap_or_default();
            proof.shape = Some(shape::capture(
                bytes,
                &proof.patches,
                ShapeRules {
                    dead,
                    protected: &protected,
                    motions: &[],
                    keep_rustc,
                },
                parsed,
                false,
            )?);
        }
    }
    state::encode(invocation, &proofs, &protected, image, window.as_ref(), &[])
}

fn capture(
    bytes: &[u8],
    proof: &Proof,
    protected: Option<&[u64]>,
    keep_rustc: bool,
    parsed: Option<&Object<'_>>,
    dead: &[DeadSection],
    motions: &[SymbolMotion],
) -> Option<SnapshotProof> {
    let mut digest = RangeDigest::new(&proof.patches, None);
    for read in &proof.reads {
        digest.write(read.start, &bytes[read.clone()]);
    }
    let shape = if proof.relocatable {
        protected.and_then(|protected| {
            shape::capture(
                bytes,
                &proof.patches,
                ShapeRules {
                    dead,
                    protected,
                    motions,
                    keep_rustc,
                },
                parsed,
                true,
            )
        })
    } else {
        None
    };
    Some(SnapshotProof {
        digest: digest.finish()?,
        shape,
    })
}

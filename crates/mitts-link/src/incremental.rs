/*
 * Mitts Link — Reuse of a verified executable layout
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod cache;
mod dead;
mod invocation;
mod layout;
mod names;
mod preflight;
mod range_io;
mod record;
mod repair;
mod shape;
mod state;
mod state_image;
pub(crate) mod symbol_motion;
mod verification;
mod window;
mod workers;

use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

use blake3::Hasher;

pub use cache::Cache;
pub(crate) use dead::{collect as collect_dead_sections, DeadSection};
use invocation::fingerprint;
pub(crate) use invocation::prefetch_identity;
pub(crate) use layout::copy_only;
pub use layout::{collect, Patch, Recording};
pub use names::ProtectedNames;
pub use record::record;
use shape::VerificationBudget;
use state::{Proof, State};
pub(crate) use state_image::Frame;
use verification::verify;
pub(crate) use window::Window;
use workers::verify_with_image;

use crate::bytes::Result;
use crate::input_file::{verify_incremental_snapshot, ReadBudget, EAGER_BYTES};
use crate::object::Object;
use crate::options::Options;
use crate::workers::parallel;

const MAX_SNAPSHOT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SINGLE_SNAPSHOT_BYTES: u64 = 8 * 1024 * 1024;

pub struct Layout<'a> {
    pub patches: Vec<Vec<Patch>>,
    pub protected_suffixes: Option<Vec<u64>>,
    pub standalone: Vec<Option<Object<'a>>>,
    pub dead_sections: Vec<Vec<DeadSection>>,
    pub window: Option<Window>,
    pub(crate) motions: Vec<symbol_motion::SymbolMotion>,
}

pub fn validate_path(options: &Options, path: &Path) -> Result<()> {
    let state = resolved_path(path);
    if state == resolved_path(&options.output)
        || options
            .inputs
            .files
            .iter()
            .any(|input| state == resolved_path(&input.path))
    {
        return Err(
            "incremental state must use a separate path from link inputs and output".into(),
        );
    }
    Ok(())
}

fn resolved_path(path: &Path) -> PathBuf {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    path.canonicalize()
        .or_else(|_| {
            let name = path.file_name().unwrap_or_default();
            parent.canonicalize().map(|parent| parent.join(name))
        })
        .unwrap_or_else(|_| path.into())
}

pub(crate) fn try_reuse(options: &Options, mut frames: [Option<Frame>; 2]) -> Option<Vec<u8>> {
    let mut observed = None;
    if let [Some(primary), Some(previous)] = &mut frames {
        let files = options.inputs.files.len();
        match (
            primary.input_summaries(files),
            previous.input_summaries(files),
        ) {
            (Some(primary), Some(previous)) => {
                let (previous_first, lengths) =
                    preflight::compare_slots(options, primary, previous);
                observed = Some(lengths);
                if previous_first {
                    frames.swap(0, 1);
                }
            }
            (None, Some(_)) => frames[0] = None,
            (Some(_), None) => frames[1] = None,
            (None, None) => return None,
        }
    }
    frames
        .into_iter()
        .flatten()
        .find_map(|frame| reuse_frame(options, frame, observed.as_deref()))
}

fn reuse_frame(
    options: &Options,
    mut frame: Frame,
    observed: Option<&[Option<preflight::InputObservation>]>,
) -> Option<Vec<u8>> {
    let files = options.inputs.files.len();
    let recorded_at = frame.modified();
    let summary = frame.input_summaries(files)?;
    #[cfg(target_os = "linux")]
    preflight::hint_archives(options, summary);
    if !preflight::allows_reuse(options, summary, observed, recorded_at) {
        return None;
    }
    let (state, image) = State::read(frame, files)?;
    if fingerprint(options, &state.files)? != state.invocation {
        return None;
    }
    let paths = paths(options);
    let budget = VerificationBudget::default();
    let keep_rustc = options.shared.is_some();
    let (mut image, updates) = verify_with_image(image, &state.files, |index| {
        verify(
            paths[index],
            index,
            &state,
            &budget,
            keep_rustc,
            state
                .window
                .as_ref()
                .filter(|window| window.file == index)
                .map(|window| window.patch),
        )
    })?;
    if updates.iter().any(|update| update.suffixes.is_some())
        && !names::consistent(
            updates
                .iter()
                .zip(&state.files)
                .filter_map(|(data, proof)| {
                    let old = &proof.shape.as_ref()?.suffixes;
                    Some((old.as_slice(), data.suffixes.as_deref().unwrap_or(old)))
                }),
        )
    {
        return None;
    }
    if updates.iter().any(|update| !update.repairs.is_empty()) {
        if updates
            .iter()
            .any(|update| update.symbol_deltas.iter().any(|&delta| delta != 0))
        {
            return None;
        }
        state.validate_repairs(image.len(), &updates)?;
    }
    window::apply_updates(&mut image, &state, &updates)?;
    symbol_motion::apply(&mut image, &state.motions, &updates)?;
    for repair in updates.into_iter().flat_map(|update| update.repairs) {
        repair.apply(&mut image)?;
    }
    Some(image)
}

pub fn freeze(options: &Options) -> bool {
    let paths = paths(options);
    let Some(expected) = paths
        .iter()
        .map(|path| snapshot_kind(path))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let size = expected
        .iter()
        .try_fold(0u64, |sum, &len| sum.checked_add(len.unwrap_or(0)));
    if size.is_none_or(|size| size > MAX_SNAPSHOT_BYTES) {
        return false;
    }
    let Some(snapshots) = parallel(
        paths.len(),
        |index| expected[index].unwrap_or(0) as usize,
        |index| match expected[index] {
            Some(len) => snapshot(paths[index], len).map(Some),
            None => Some(None),
        },
    ) else {
        return false;
    };
    if snapshots
        .iter()
        .flatten()
        .any(|data| data.starts_with(crate::archive::THIN))
    {
        return false;
    }
    let budget = ReadBudget::default();
    for (input, snapshot) in options.inputs.files.iter().zip(snapshots) {
        if let Some(bytes) = snapshot {
            if input.install_snapshot(bytes, budget.clone()).is_err() {
                return false;
            }
        } else {
            input.observe_archive_reads(budget.clone());
        }
    }
    true
}

fn paths(options: &Options) -> Vec<&Path> {
    options
        .inputs
        .files
        .iter()
        .map(|input| input.path.as_path())
        .collect()
}

struct Verified {
    bytes: Option<Vec<u8>>,
    suffixes: Option<Vec<u64>>,
    resized: bool,
    window_len: Option<usize>,
    repairs: Vec<repair::Update>,
    symbol_deltas: Vec<i64>,
}

struct RangeDigest<'a, 'b> {
    hasher: Hasher,
    patches: &'a [Patch],
    updates: Option<&'b mut Vec<u8>>,
}

impl<'a, 'b> RangeDigest<'a, 'b> {
    fn new(patches: &'a [Patch], updates: Option<&'b mut Vec<u8>>) -> Self {
        Self {
            hasher: Hasher::new(),
            patches,
            updates,
        }
    }

    fn write(&mut self, offset: usize, data: &[u8]) {
        let end = offset + data.len();
        let mut start = offset;
        while let Some((patch, later)) = self.patches.split_first() {
            if patch.len == 0 {
                self.patches = later;
                continue;
            }
            if patch.source >= end {
                break;
            }
            let from = start.max(patch.source);
            let patch_end = patch.source + patch.len;
            let to = end.min(patch_end);
            self.hasher.update(&data[start - offset..from - offset]);
            if patch.fde_code_section.is_some() {
                // A changed FDE length must go through the section-shape proof.
                self.hasher.update(&data[from - offset..to - offset]);
            }
            if let Some(updates) = &mut self.updates {
                updates.extend_from_slice(&data[from - offset..to - offset]);
            }
            if to < patch_end {
                return;
            }
            self.patches = later;
            start = to;
        }
        self.hasher.update(&data[start - offset..]);
    }

    fn finish(self) -> Option<[u8; 32]> {
        self.patches
            .iter()
            .all(|patch| patch.len == 0)
            .then(|| *self.hasher.finalize().as_bytes())
    }
}

fn snapshot(path: &Path, expected: u64) -> Option<Vec<u8>> {
    let (mut file, metadata) = open_regular(path)?;
    if metadata.len() != expected {
        return None;
    }
    let data = read_file(&mut file, usize::try_from(metadata.len()).ok()?)?;
    verify_incremental_snapshot(&file, &metadata).ok()?;
    Some(data)
}

fn snapshot_kind(path: &Path) -> Option<Option<u64>> {
    let (mut file, metadata) = open_regular(path)?;
    if metadata.len() > EAGER_BYTES {
        let mut prefix = [0; 8];
        file.read_exact(&mut prefix).ok()?;
        if prefix == crate::archive::MAGIC {
            return Some(None);
        }
    }
    (metadata.len() <= MAX_SINGLE_SNAPSHOT_BYTES).then_some(Some(metadata.len()))
}

fn open_regular(path: &Path) -> Option<(File, Metadata)> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata))
}

fn read_file(file: &mut File, size: usize) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    data.try_reserve_exact(size).ok()?;
    file.take(size as u64 + 1).read_to_end(&mut data).ok()?;
    (data.len() == size).then_some(data)
}

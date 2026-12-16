// Mitts Build — bounded, disposable local plan snapshot.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::packed;
use super::{state, Path, Snapshot, Stamp};
use crate::core::hash::Sha256;
use std::fs;
use std::io::{Read, Write};

const MAGIC: &[u8] = b"mitts-cmake-plan-v1\n";
const LIMIT: u64 = 32 << 20;

// Tie the snapshot to the corresponding full state. Older Mitts binaries
// can still update that file without knowing about this fast path.
pub(super) fn load(build: &Path) -> Option<Snapshot> {
    let file = fs::File::open(build.join(".mitts/cmake-plan.bin")).ok()?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let (digest, compressed) = bytes.strip_prefix(MAGIC)?.split_at_checked(64)?;
    if Sha256::digest(compressed).as_bytes() != digest {
        return None;
    }
    let data = packed::expand(compressed, LIMIT)?;
    let (stamp, snapshot): (Stamp, Snapshot) = serde_json::from_slice(&data).ok()?;
    (Stamp::of(&state::path(build))? == stamp).then_some(snapshot)
}

pub(super) fn write(build: &Path, snapshot: &Snapshot) -> Option<()> {
    let stamp = Stamp::of(&state::path(build))?;
    let data = serde_json::to_vec(&(stamp, snapshot)).ok()?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    let packed = packed::compress(&data)?;
    let dir = build.join(".mitts");
    let tmp = dir.join(format!("cmake-plan.{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp).ok()?;
    let result = file
        .write_all(MAGIC)
        .and_then(|_| file.write_all(Sha256::digest(&packed).as_bytes()))
        .and_then(|_| file.write_all(&packed));
    drop(file);
    if result
        .and_then(|_| fs::rename(&tmp, dir.join("cmake-plan.bin")))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
        return None;
    }
    Some(())
}

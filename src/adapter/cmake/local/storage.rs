// Mitts Build — bounded, disposable local plan snapshot.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::binary;
use super::{state, Path, Snapshot, Stamp};

const LIMIT: u64 = 128 << 20;

pub(super) fn load(build: &Path) -> Option<Snapshot> {
    let file = build.join(".mitts/cmake-plan.bin");
    let (stamp, snapshot): (Stamp, Snapshot) = binary::read(&file, binary::PLAN, LIMIT)?;
    (Stamp::of(&state::path(build))? == stamp).then_some(snapshot)
}

pub(super) fn write(build: &Path, snapshot: &Snapshot) -> Option<()> {
    let file = build.join(".mitts/cmake-plan.bin");
    let stamp = Stamp::of(&state::path(build))?;
    binary::write(&file, binary::PLAN, LIMIT, &(stamp, snapshot), &[]).ok()
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_plan_includes_optional_generator_and_requires_matching_state() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path();
        state::State::default().save(build).unwrap();
        let plan = Snapshot {
            generator: Some(state::EdgeRecord {
                command: "configure".into(),
                discovered: vec![("input".into(), "".into())].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        write(build, &plan).unwrap();
        assert_eq!(load(build).unwrap().generator, plan.generator);
        // Two writes of identical bytes can have the same length and
        // timestamp. Write a different state even on coarse clocks.
        let mut changed = state::State::default();
        changed.edges.insert("new.o".into(), Default::default());
        changed.save(build).unwrap();
        assert!(load(build).is_none());
    }
}

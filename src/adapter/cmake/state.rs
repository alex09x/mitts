/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `.mitts/cmake-state.json` in a build directory: what each edge was last built from, so
//! an unchanged edge is skipped, and the stat memo of the file hasher.

use super::hasher::{Memo, Stamp};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 1;

/// The last successful run of one edge, keyed by its first output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preprocessed: Option<super::preprocess::Proof>,
    /// Elapsed time on the last real compile. Never used for cache validity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile_us: Option<u64>,
    /// Digest of the command (and response file content).
    pub command: String,
    /// The cache key of a cached edge's result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Inputs the depfile reported, with their content hash when the edge is cached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discovered: Vec<(String, String)>,
    /// Outputs as they were left, to notice one changed or replaced behind Mitts' back.
    pub outputs: Vec<(String, Stamp)>,
    /// For an uncached edge: the newest input time (ns) when it last ran. A later input
    /// time reruns it, whatever times its outputs have (copies and symlinks keep old ones).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_time: Option<i128>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub schema: u32,
    pub edges: HashMap<String, EdgeRecord>,
    pub memo: HashMap<PathBuf, Memo>,
    #[serde(default)]
    pub(super) searches: HashMap<PathBuf, super::probes::Search>,
}

pub fn path(build_dir: &Path) -> PathBuf {
    build_dir.join(".mitts").join("cmake-state.json")
}

impl State {
    /// The saved state, or an empty one when there is none or it is from another schema.
    pub fn load(build_dir: &Path) -> State {
        std::fs::read(path(build_dir))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
            .filter(|state| state.schema == SCHEMA)
            .unwrap_or_default()
    }

    pub fn save(&mut self, build_dir: &Path) -> Result<()> {
        self.schema = SCHEMA;
        let file = path(build_dir);
        let dir = file.parent().expect("state file has a parent");
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("cmake-state.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(self)?)
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        std::fs::rename(&tmp, &file)
            .with_context(|| format!("failed to replace {}", file.display()))?;
        Ok(())
    }
}

/// The outputs of an edge with their current stamps; `None` when one is missing.
pub fn output_stamps(build_dir: &Path, outputs: &[String]) -> Option<Vec<(String, Stamp)>> {
    outputs
        .iter()
        .map(|o| Stamp::of(&build_dir.join(o)).map(|s| (o.clone(), s)))
        .collect()
}

/// Are the outputs the ones recorded? Size, modification time and inode; not the change
/// time, which moves whenever another restore links the same store object elsewhere.
pub fn outputs_intact(build_dir: &Path, recorded: &[(String, Stamp)], outputs: &[String]) -> bool {
    let Some(now) = output_stamps(build_dir, outputs) else {
        return false;
    };
    now.len() == recorded.len()
        && now.iter().zip(recorded).all(|((a, x), (b, y))| {
            a == b && x.len == y.len && x.mtime_ns == y.mtime_ns && x.ino == y.ino
        })
}

#[cfg(test)]
mod tests {
    use super::{EdgeRecord, State};

    #[test]
    fn state_round_trips_and_ignores_other_schemas() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        state.edges.insert(
            "a.o".into(),
            EdgeRecord {
                command: "c".into(),
                ..EdgeRecord::default()
            },
        );
        state.save(dir.path()).unwrap();
        assert_eq!(State::load(dir.path()).edges["a.o"].command, "c");
        std::fs::write(
            super::path(dir.path()),
            r#"{"schema":99,"edges":{},"memo":{}}"#,
        )
        .unwrap();
        assert!(State::load(dir.path()).edges.is_empty());
    }
}

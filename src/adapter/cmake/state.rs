/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `.mitts/cmake-state.bin` in a build directory: what each edge was last built from, so
//! an unchanged edge is skipped, and the stat memo of the file hasher.

use super::hasher::{Memo, Stamp};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod dependencies;
mod storage;
pub use dependencies::Dependencies;

const SCHEMA: u32 = 3;

/// The last successful run of one edge, keyed by its first output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRecord {
    #[serde(default)]
    pub preprocessed: Option<super::preprocess::Proof>,
    /// Elapsed time on the last real compile. Never used for cache validity.
    #[serde(default)]
    pub compile_us: Option<u64>,
    /// Digest of the command (and response file content).
    pub command: String,
    /// The cache key of a cached edge's result.
    #[serde(default)]
    pub key: Option<String>,
    /// Inputs the depfile reported, with their content hash when the edge is cached.
    #[serde(default)]
    pub discovered: Dependencies,
    /// Outputs as they were left, to notice one changed or replaced behind Mitts' back.
    pub outputs: Vec<(String, Stamp)>,
    /// For an uncached edge: the newest input time (ns) when it last ran. A later input
    /// time reruns it, whatever times its outputs have (copies and symlinks keep old ones).
    #[serde(default)]
    pub input_time: Option<i128>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub schema: u32,
    pub edges: HashMap<String, EdgeRecord>,
    pub memo: HashMap<PathBuf, Memo>,
    #[serde(default)]
    pub(super) searches: HashMap<PathBuf, super::probes::Search>,
    #[serde(default)]
    packed: Packed,
}

/// The depfile entries of all edges: a large project names the same few
/// thousand headers, with their hashes, in hundreds of edges. The file keeps
/// each (path, hash) pair once and every edge refers to it by number.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Packed {
    files: Vec<(String, String)>,
    refs: HashMap<String, Vec<u32>>,
}

impl State {
    pub(super) fn legacy(&self) -> bool {
        matches!(self.schema, 1 | 2)
    }

    fn unpack_legacy(&mut self) -> Option<()> {
        let packed = std::mem::take(&mut self.packed);
        for (name, refs) in packed.refs {
            let record = self.edges.get_mut(&name)?;
            record.discovered = refs
                .iter()
                .map(|&i| packed.files.get(i as usize).cloned())
                .collect::<Option<Dependencies>>()?;
        }
        Some(())
    }
}

pub fn path(build_dir: &Path) -> PathBuf {
    build_dir.join(".mitts").join("cmake-state.bin")
}

impl State {
    pub fn load(build_dir: &Path) -> State {
        let file = path(build_dir);
        // Never fall back to an older JSON record after binary corruption.
        if !matches!(file.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return storage::load(&file).unwrap_or_default();
        }
        std::fs::read(file.with_extension("json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
            .filter(State::legacy)
            .and_then(|mut state| state.unpack_legacy().map(|_| state))
            .unwrap_or_default()
    }

    pub fn save(&mut self, build_dir: &Path) -> Result<()> {
        let file = path(build_dir);
        std::fs::create_dir_all(file.parent().expect("state file has a parent"))?;
        storage::save(&file, self)?;
        if self.legacy() {
            // Retire only a successfully decoded legacy graph, after rename.
            let _ = std::fs::remove_file(file.with_extension("json"));
            let _ = std::fs::remove_file(file.with_file_name("cmake-noop.json"));
        }
        self.schema = SCHEMA;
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
    fn legacy_states_migrate_without_reverting_to_stale_json() {
        for json in [
            r#"{"schema":1,"edges":{"a":{"command":"cc","outputs":[],"discovered":[["h","abc"]]}},"memo":{}}"#,
            r#"{"schema":2,"edges":{"a":{"command":"cc","outputs":[]}},"memo":{},"packed":{"files":[["h","abc"]],"refs":{"a":[0]}}}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = super::path(dir.path());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file.with_extension("json"), json).unwrap();
            let mut legacy = State::load(dir.path());
            assert_eq!(legacy.edges["a"].discovered[0].1, "abc");
            legacy.save(dir.path()).unwrap();
            assert!(!file.with_extension("json").exists());
            std::fs::write(file.with_extension("json"), json).unwrap();
            let mut current = State::load(dir.path());
            assert!(current.edges["a"].discovered.is_mapped());
            current.save(dir.path()).unwrap();
            assert!(current.edges["a"].discovered.is_mapped());
            drop(current);
            std::fs::write(file, b"truncated").unwrap();
            assert!(State::load(dir.path()).edges.is_empty());
        }
    }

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
        let header = ("h.h".to_string(), "abc".to_string());
        state.edges.get_mut("a.o").unwrap().discovered = vec![header.clone()].into();
        state.edges.insert(
            "b.o".into(),
            EdgeRecord {
                discovered: vec![header.clone(), ("g.h".into(), "def".into())].into(),
                ..EdgeRecord::default()
            },
        );
        state.save(dir.path()).unwrap();
        // The state in memory keeps its depfile entries after the save.
        assert_eq!(state.edges["a.o"].discovered[0], header);
        let bytes = std::fs::read(super::path(dir.path())).unwrap();
        assert_eq!(bytes.windows(3).filter(|w| *w == b"h.h").count(), 1);
        let loaded = State::load(dir.path());
        assert_eq!(loaded.edges["a.o"].command, "c");
        let a = &loaded.edges["a.o"].discovered;
        let b = &loaded.edges["b.o"].discovered;
        assert_eq!(a.iter().next(), Some(&header));
        assert_eq!(b.iter().nth(1).unwrap().0, "g.h");
        assert!(std::ptr::eq(
            a.iter().next().unwrap(),
            b.iter().next().unwrap()
        ));
        assert!(a.is_mapped() && b.is_mapped());
        // Old readers must see their own snapshot after a replacement.
        State::default().save(dir.path()).unwrap();
        assert_eq!(a.iter().next(), Some(&header));
        drop(loaded);
        std::fs::write(
            super::path(dir.path()),
            r#"{"schema":99,"edges":{},"memo":{}}"#,
        )
        .unwrap();
        assert!(State::load(dir.path()).edges.is_empty());
    }
}

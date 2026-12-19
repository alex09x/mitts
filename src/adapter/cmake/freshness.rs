/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Ninja's rule for edges Mitts does not cache: run when an output is missing, an input is
//! newer than the oldest output, or the command changed since the last run.

use super::ninja::{Edge, Manifest};
use super::state::EdgeRecord;
use std::collections::HashMap;
use std::path::Path;
use std::time::SystemTime;

pub fn dirty(
    manifest: &Manifest,
    producers: &HashMap<String, usize>,
    dir: &Path,
    edge: &Edge,
    previous: Option<&EdgeRecord>,
    command: &str,
) -> bool {
    if edge.is_phony() {
        return false;
    }
    // A generator (CMake's re-run rule) is judged by time alone, as in Ninja.
    if !edge.generator && previous.is_none_or(|r| r.command != command) {
        return true;
    }
    let mut oldest: Option<SystemTime> = None;
    for output in &edge.outputs {
        let Some(time) = mtime(&dir.join(output)) else {
            return true;
        };
        oldest = Some(oldest.map_or(time, |o| o.min(time)));
    }
    let Some(oldest) = oldest else {
        return true;
    };
    let Some(newest) = newest_input(manifest, producers, dir, edge, previous) else {
        return true;
    };
    // Ninja's rule: an input newer than when the edge last ran (or, with no such record,
    // than its oldest output).
    match previous.and_then(|r| r.input_time) {
        Some(recorded) => nanos(newest) > recorded,
        None => newest > oldest,
    }
}

/// The newest time among the edge's inputs and the inputs its depfile named last time;
/// `None` when one is missing.
pub fn newest_input(
    manifest: &Manifest,
    producers: &HashMap<String, usize>,
    dir: &Path,
    edge: &Edge,
    previous: Option<&EdgeRecord>,
) -> Option<SystemTime> {
    let discovered = previous
        .into_iter()
        .flat_map(|r| r.discovered.iter().map(|(p, _)| p));
    let mut newest = SystemTime::UNIX_EPOCH;
    for input in edge.data_inputs().iter().chain(discovered) {
        newest = newest.max(input_time(manifest, producers, dir, input, 0)?);
    }
    Some(newest)
}

pub fn nanos(time: SystemTime) -> i128 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The time of an input; a phony output that is not a file has the newest time of its
/// own inputs, and an empty phony is never newer than anything.
fn input_time(
    manifest: &Manifest,
    producers: &HashMap<String, usize>,
    dir: &Path,
    path: &str,
    depth: usize,
) -> Option<SystemTime> {
    if let Some(time) = mtime(&dir.join(path)) {
        return Some(time);
    }
    let edge = &manifest.edges[*producers.get(path)?];
    if !edge.is_phony() || depth > 64 {
        return None;
    }
    let mut newest = SystemTime::UNIX_EPOCH;
    for input in edge.data_inputs() {
        newest = newest.max(input_time(manifest, producers, dir, input, depth + 1)?);
    }
    Some(newest)
}

#[cfg(test)]
mod tests {
    use super::dirty;
    use crate::adapter::cmake::graph::producers;
    use crate::adapter::cmake::ninja::parse_str;
    use crate::adapter::cmake::state::EdgeRecord;

    #[test]
    fn command_change_missing_output_and_newer_input_are_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let m = parse_str("rule r\n  command = gen\nbuild out: r in\n").unwrap();
        let p = producers(&m).unwrap();
        let edge = &m.edges[0];
        let record = EdgeRecord {
            command: "c".into(),
            ..EdgeRecord::default()
        };
        std::fs::write(dir.path().join("in"), "x").unwrap();
        assert!(dirty(&m, &p, dir.path(), edge, Some(&record), "c"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.path().join("out"), "y").unwrap();
        assert!(!dirty(&m, &p, dir.path(), edge, Some(&record), "c"));
        assert!(dirty(&m, &p, dir.path(), edge, Some(&record), "other"));
        assert!(dirty(&m, &p, dir.path(), edge, None, "c"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.path().join("in"), "z").unwrap();
        assert!(dirty(&m, &p, dir.path(), edge, Some(&record), "c"));

        // A copy that kept its source's old time: clean once the run time of `in` is recorded.
        let newest = super::newest_input(&m, &p, dir.path(), edge, None).unwrap();
        let recorded = EdgeRecord {
            input_time: Some(super::nanos(newest)),
            ..record
        };
        assert!(!dirty(&m, &p, dir.path(), edge, Some(&recorded), "c"));
    }
}

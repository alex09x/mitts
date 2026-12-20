// Mitts Build — trust the CMake edges an edit cannot reach.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! After an edit the snapshot names the files whose stamps moved, and only
//! files of edges: no manifest, compiler, library or searched directory
//! changed. An edge that touches none of them, directly or through an edge
//! upstream, keeps every input it was last built from, so the build skips
//! its checks. Everything else takes the full path.

use super::super::graph;
use super::super::ninja::{canonicalize, Manifest};
use super::super::state::State;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// First outputs of the planned edges that cannot have changed.
pub(in crate::adapter::cmake) fn trusted(
    build: &Path,
    manifest: &Manifest,
    state: &State,
    targets: &[String],
    changed: &HashSet<PathBuf>,
) -> HashSet<String> {
    let Ok(producers) = graph::producers(manifest) else {
        return HashSet::new();
    };
    let Ok(plan) = graph::plan(manifest, &producers, targets, build) else {
        return HashSet::new();
    };
    // Hundreds of edges name the same headers: resolve each name once.
    let mut seen: HashMap<&str, bool> = HashMap::new();
    let planned: HashSet<usize> = plan.edges.iter().copied().collect();
    // An edge is dirty when one of its own files moved.
    let mut dirty: HashSet<usize> = HashSet::new();
    for &i in &plan.edges {
        let edge = &manifest.edges[i];
        let record = edge.outputs.first().and_then(|o| state.edges.get(o));
        let deps = record
            .into_iter()
            .flat_map(|r| r.discovered.iter().map(|(p, _)| p));
        // Every file a local clock proof read, too.
        let clock = record
            .and_then(|r| r.preprocessed.as_ref())
            .and_then(|p| p.local_clock.as_ref())
            .map(|c| c.parts().0)
            .unwrap_or_default();
        let touched = edge
            .outputs
            .iter()
            .chain(&edge.inputs)
            .chain(deps)
            .chain(clock.iter().map(|(p, _)| p))
            .any(|name| moved(&mut seen, name, build, changed));
        if touched || (record.is_none() && !edge.is_phony()) {
            dirty.insert(i);
        }
    }
    // Then every edge downstream of a dirty one, until nothing changes.
    let consumers = consumers(manifest, &producers, &planned);
    let mut queue: Vec<usize> = dirty.iter().copied().collect();
    while let Some(i) = queue.pop() {
        for &next in consumers.get(&i).into_iter().flatten() {
            if dirty.insert(next) {
                queue.push(next);
            }
        }
    }
    plan.edges
        .iter()
        .filter(|i| !dirty.contains(i))
        .filter_map(|&i| manifest.edges[i].outputs.first().cloned())
        .collect()
}

fn moved<'a>(
    seen: &mut HashMap<&'a str, bool>,
    name: &'a str,
    build: &Path,
    changed: &HashSet<PathBuf>,
) -> bool {
    *seen
        .entry(name)
        .or_insert_with(|| changed.contains(&build.join(canonicalize(name))))
}

// Producer edge -> the planned edges that read one of its outputs.
fn consumers(
    manifest: &Manifest,
    producers: &HashMap<String, usize>,
    planned: &HashSet<usize>,
) -> HashMap<usize, Vec<usize>> {
    let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
    for &i in planned {
        for input in &manifest.edges[i].inputs {
            if let Some(&producer) = producers.get(&canonicalize(input)) {
                map.entry(producer).or_default().push(i);
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::cmake::ninja::parse_str;
    use crate::adapter::cmake::state::EdgeRecord;

    #[test]
    fn edits_dirty_their_edges_and_everything_downstream() {
        let manifest = parse_str(
            "rule cc\n  command = cc $in -o $out\n\
             build a.o: cc a.c\nbuild b.o: cc b.c\n\
             build lib.a: cc a.o b.o\nbuild c.o: cc c.c\nbuild app: cc lib.a\n\
             build all: phony app c.o\ndefault all\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        for out in ["a.o", "b.o", "lib.a", "c.o", "app"] {
            state.edges.insert(out.into(), EdgeRecord::default());
        }
        state.edges.get_mut("b.o").unwrap().discovered = vec![("b.h".into(), String::new())].into();
        let changed: HashSet<PathBuf> = [dir.path().join("b.h")].into_iter().collect();
        let trusted = trusted(dir.path(), &manifest, &state, &["all".into()], &changed);
        let mut names: Vec<_> = trusted.into_iter().collect();
        names.sort();
        assert_eq!(names, ["a.o", "c.o"]);
    }
}

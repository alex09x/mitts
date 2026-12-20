// Mitts Build — binary CMake graph metadata and dense dependency IDs.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{binary, hasher::Memo, hasher::Stamp, preprocess::Proof, probes::Search};
use super::dependencies::{Dependencies, Pair, Table};
use super::{EdgeRecord, State};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const LIMIT: u64 = 512 << 20;

// These layouts are positional. The same types are instantiated with
// references for writing and owned fields for reading. The IDs follow
// metadata in edge order, with exactly 'count' entries per edge.
#[derive(Serialize, Deserialize)]
struct Graph<E, F, M, S> {
    edges: E,
    files: F,
    memo: M,
    searches: S,
}

#[derive(Serialize, Deserialize)]
struct Record<S, P, O> {
    name: S,
    preprocessed: Option<P>,
    compile_us: Option<u64>,
    command: S,
    key: Option<S>,
    outputs: O,
    input_time: Option<i128>,
    count: u32,
}

type DiskGraph = Graph<
    Vec<Record<String, Proof, Vec<(String, Stamp)>>>,
    Vec<Pair>,
    HashMap<PathBuf, Memo>,
    HashMap<PathBuf, Search>,
>;

pub(super) fn save(path: &Path, state: &State) -> Result<()> {
    let mut edges = Vec::with_capacity(state.edges.len());
    let mut files = Vec::new();
    let mut ids = HashMap::new();
    let mut refs = Vec::new();
    // Most edges survive an incremental build unchanged. Translate each
    // old ID once, even if thousands of edges use the same path and hash.
    // Only keep live pairs; dropped headers must not accumulate forever.
    let mut translation = None;
    let mut intern = |pair| -> Result<u32> {
        if let Some(&id) = ids.get(pair) {
            return Ok(id);
        }
        let id = u32::try_from(files.len())?;
        files.push(pair);
        ids.insert(pair, id);
        Ok(id)
    };
    for (name, r) in &state.edges {
        let count = u32::try_from(r.discovered.len())?;
        if let Some((table, indices)) = r.discovered.indexed() {
            let (origin, map) =
                translation.get_or_insert_with(|| (table, vec![None; table.files.len()]));
            for old in indices {
                let id = if std::ptr::eq(*origin, table) {
                    if let Some(id) = map[old] {
                        id
                    } else {
                        let id = intern(&table.files[old])?;
                        map[old] = Some(id);
                        id
                    }
                } else {
                    intern(&table.files[old])?
                };
                refs.push(id);
            }
        } else {
            for pair in r.discovered.iter() {
                refs.push(intern(pair)?);
            }
        }
        edges.push(Record {
            name,
            preprocessed: r.preprocessed.as_ref(),
            compile_us: r.compile_us,
            command: &r.command,
            key: r.key.as_ref(),
            outputs: &r.outputs,
            input_time: r.input_time,
            count,
        });
    }
    let tail: Vec<u8> = if files.len() <= 65536 {
        refs.into_iter()
            .flat_map(|i| (i as u16).to_le_bytes())
            .collect()
    } else {
        refs.into_iter().flat_map(u32::to_le_bytes).collect()
    };
    let graph = Graph {
        edges,
        files,
        memo: &state.memo,
        searches: &state.searches,
    };
    binary::write(path, binary::STATE, LIMIT, &graph, &tail)
        .with_context(|| format!("failed to save {}", path.display()))
}

pub(super) fn load(path: &Path) -> Option<State> {
    let (graph, map, mut offset) = binary::mapped::<DiskGraph>(path, binary::STATE, LIMIT)?;
    let table = Arc::new(Table {
        files: graph.files,
        map,
    });
    let mut edges = HashMap::with_capacity(graph.edges.len());
    for record in graph.edges {
        let edge = EdgeRecord {
            preprocessed: record.preprocessed,
            compile_us: record.compile_us,
            command: record.command,
            key: record.key,
            outputs: record.outputs,
            input_time: record.input_time,
            discovered: Dependencies::mapped(&table, &mut offset, record.count)?,
        };
        if edges.insert(record.name, edge).is_some() {
            return None;
        }
    }
    if offset != table.map.len() {
        return None;
    }
    Some(State {
        schema: super::SCHEMA,
        edges,
        memo: graph.memo,
        searches: graph.searches,
        ..State::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_checksum_cannot_hide_an_invalid_index_or_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph");
        let graph = DiskGraph {
            edges: vec![Record {
                name: "a".into(),
                preprocessed: None,
                compile_us: Some(1),
                command: "cc".into(),
                key: None,
                outputs: vec![],
                input_time: Some(-1),
                count: 1,
            }],
            files: vec![("a.h".into(), "hash".into())],
            memo: HashMap::new(),
            searches: HashMap::new(),
        };
        for ids in [vec![1, 0], vec![0], vec![0, 0, 0], vec![]] {
            binary::write(&path, binary::STATE, LIMIT, &graph, &ids).unwrap();
            assert!(load(&path).is_none());
        }
    }

    #[test]
    fn rewrite_reindexes_live_pairs_from_different_snapshots_and_fresh_edges() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let add = |state: &mut State, name: &str, hash: &str| {
            state.edges.insert(
                name.into(),
                EdgeRecord {
                    discovered: vec![("common.h".into(), hash.into())].into(),
                    ..Default::default()
                },
            );
        };
        let mut first = State::default();
        add(&mut first, "one", "v1");
        add(&mut first, "removed", "stale-hash");
        first.save(root).unwrap();
        let mut old = State::load(root);
        let mut second = State::default();
        add(&mut second, "two", "v2");
        second.save(root).unwrap();
        let mut combined = State::load(root);
        combined
            .edges
            .insert("one".into(), old.edges.remove("one").unwrap());
        add(&mut combined, "three", "v1");
        combined.save(root).unwrap();
        let loaded = State::load(root);
        for (name, expected) in [("one", "v1"), ("two", "v2"), ("three", "v1")] {
            assert_eq!(
                loaded.edges[name].discovered.iter().next().unwrap().1,
                expected
            );
        }
        let deps = &loaded.edges["one"].discovered;
        assert_eq!(deps.indexed().unwrap().0.files.len(), 2);
    }

    #[test]
    fn large_table_keeps_the_high_bits_of_the_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let discovered = (0..=65536).map(|i| (i.to_string(), "h".into())).collect();
        state.edges.insert(
            "a".into(),
            EdgeRecord {
                discovered,
                ..Default::default()
            },
        );
        state.save(dir.path()).unwrap();
        let loaded = State::load(dir.path());
        let deps = &loaded.edges["a"].discovered;
        assert_eq!(deps.iter().last().unwrap().0, "65536");
        assert!(deps.is_mapped());
    }
}

/*
 * Mitts Link — ELF section reachability
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;
use std::ops::Range;

use crate::link::LinkSymbols;
use crate::object::{Object, ABS, RETAIN};

const NO_EDGE: usize = usize::MAX;

struct Edge {
    target: usize,
    next: usize,
}

struct RelocationRun {
    object: usize,
    tables: Range<usize>,
    next: usize,
}

pub struct SectionGraph {
    object_starts: Vec<usize>,
    outgoing: Vec<usize>,
    edges: Vec<Edge>,
    relocations_by_section: Vec<usize>,
    relocation_runs: Vec<RelocationRun>,
    reference_nodes: BTreeMap<usize, usize>,
    boundaries: BTreeMap<(usize, usize), usize>,
    roots: Vec<usize>,
    fde_minimums: Vec<u64>,
}

pub struct LiveSections {
    object_starts: Vec<usize>,
    live: Vec<bool>,
    relocations: usize,
    fde_minimums: Vec<u64>,
}

impl SectionGraph {
    pub fn new(objects: &[Object<'_>], entry: Option<(usize, usize)>) -> Self {
        let mut count = 0;
        let object_starts = objects
            .iter()
            .map(|object| {
                let start = count;
                count += object.sections.len();
                start
            })
            .collect::<Vec<_>>();
        let mut graph = Self {
            roots: entry
                .into_iter()
                .map(|(object, index)| object_starts[object] + index)
                .collect(),
            object_starts,
            outgoing: vec![NO_EDGE; count],
            edges: Vec::new(),
            relocations_by_section: vec![NO_EDGE; count],
            relocation_runs: Vec::new(),
            reference_nodes: BTreeMap::new(),
            boundaries: BTreeMap::new(),
            fde_minimums: Vec::new(),
        };
        for (oid, object) in objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if section.allocated() && section.flags & RETAIN != 0 {
                    graph.roots.push(graph.section(oid, sid));
                }
            }
            for group in &object.groups {
                let first = graph.object_starts[oid];
                let mut members = group
                    .members
                    .iter()
                    .filter(|&&sid| object.sections[sid].allocated())
                    .map(|&sid| first + sid);
                if let Some(anchor) = members.next() {
                    for member in members {
                        graph.edge(anchor, member);
                        graph.edge(member, anchor);
                    }
                }
            }
            // Index contiguous runs without resolving their symbols. Most of
            // a large archive's sections may never enter the reachable set.
            let mut start = 0;
            for run in object
                .relocations
                .tables()
                .chunk_by(|a, b| a.section == b.section)
            {
                let end = start + run.len();
                let section = run[0].section;
                if !object.sections[section].discarded
                    && object.sections[section].name != b".eh_frame"
                {
                    let node = graph.section(oid, section);
                    let next = graph.relocations_by_section[node];
                    graph.relocations_by_section[node] = graph.relocation_runs.len();
                    graph.relocation_runs.push(RelocationRun {
                        object: oid,
                        tables: start..end,
                        next,
                    });
                }
                start = end;
            }
        }
        graph
    }

    pub fn section(&self, object: usize, section: usize) -> usize {
        self.object_starts[object] + section
    }

    pub fn record_fde_bounds(&mut self) {
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        let count = self.outgoing.len();
        if count <= MAX_BYTES / size_of::<u64>()
            && self.fde_minimums.try_reserve_exact(count).is_ok()
        {
            self.fde_minimums.resize(count, 0);
        }
    }

    pub fn observe_fde_extent(&mut self, section: usize, end: u64) {
        if let Some(minimum) = self.fde_minimums.get_mut(section) {
            *minimum = (*minimum).max(end);
        }
    }

    pub fn root(&mut self, object: usize, section: usize) {
        self.roots.push(self.section(object, section));
    }

    pub fn root_referenced(&mut self, object: usize, section: usize) {
        let node = self.reference_target(object, section);
        self.roots.push(node);
    }

    pub fn boundary(&mut self, symbol: (usize, usize), node: usize) {
        self.boundaries.insert(symbol, node);
    }

    pub fn root_export(&mut self, object: usize, symbol: usize, section: usize) {
        if let Some(&node) = self.boundaries.get(&(object, symbol)) {
            self.roots.push(node);
        } else {
            self.root_referenced(object, section);
        }
    }

    pub fn attach_reference_node(&mut self, section: usize) -> usize {
        let reference = self.add_nodes(1);
        self.reference_nodes.insert(section, reference);
        self.edge(reference, section);
        reference
    }

    pub fn target(
        &self,
        symbols: &LinkSymbols<'_, '_>,
        object: usize,
        symbol: usize,
    ) -> Option<usize> {
        let (oid, sym) = symbols.definition(object, symbol)?;
        if let Some(&node) = self.boundaries.get(&(oid, sym)) {
            return Some(node);
        }
        let symbol = &symbols.objects[oid].symbols[sym];
        if symbol.section == ABS {
            return None;
        }
        let section = symbol.section as usize;
        symbols.objects[oid].sections[section]
            .allocated()
            .then(|| self.reference_target(oid, section))
    }

    fn reference_target(&self, object: usize, index: usize) -> usize {
        let section = self.section(object, index);
        self.reference_nodes
            .get(&section)
            .copied()
            .unwrap_or(section)
    }

    pub fn add_nodes(&mut self, count: usize) -> usize {
        let start = self.outgoing.len();
        self.outgoing.resize(start + count, NO_EDGE);
        start
    }

    pub fn edge(&mut self, source: usize, target: usize) {
        let next = self.outgoing[source];
        self.outgoing[source] = self.edges.len();
        self.edges.push(Edge { target, next });
    }

    pub fn reachable(mut self, symbols: &LinkSymbols<'_, '_>) -> LiveSections {
        let mut live = vec![false; self.outgoing.len()];
        let mut work = std::mem::take(&mut self.roots);
        let mut relocations = 0;
        for root in &mut work {
            *root = self.reference_nodes.get(root).copied().unwrap_or(*root);
        }
        while let Some(node) = work.pop() {
            if live[node] {
                continue;
            }
            live[node] = true;
            let mut next = self.outgoing[node];
            while next != NO_EDGE {
                let edge = &self.edges[next];
                if !live[edge.target] {
                    work.push(edge.target);
                }
                next = edge.next;
            }
            relocations += self.enqueue_relocations(node, symbols, &live, &mut work);
        }
        LiveSections {
            object_starts: self.object_starts,
            live,
            relocations,
            fde_minimums: self.fde_minimums,
        }
    }

    fn enqueue_relocations(
        &self,
        node: usize,
        symbols: &LinkSymbols<'_, '_>,
        live: &[bool],
        work: &mut Vec<usize>,
    ) -> usize {
        let mut count = 0;
        let mut next = self
            .relocations_by_section
            .get(node)
            .copied()
            .unwrap_or(NO_EDGE);
        while next != NO_EDGE {
            let run = &self.relocation_runs[next];
            let tables = &symbols.objects[run.object].relocations.tables()[run.tables.clone()];
            for relocation in tables
                .iter()
                .flat_map(|table| table.iter())
                .filter(|rela| rela.kind != 0)
            {
                count += 1;
                let target = self.target(symbols, run.object, relocation.symbol);
                if let Some(target) = target.filter(|&target| !live[target]) {
                    work.push(target);
                }
            }
            next = run.next;
        }
        count
    }
}

impl LiveSections {
    pub fn fde_minimum(&self, object: usize, section: usize) -> Option<u64> {
        self.fde_minimums
            .get(self.object_starts[object] + section)
            .copied()
    }

    // Unwind records have their own reachability accounting.
    pub fn relocation_count(&self) -> usize {
        self.relocations
    }

    pub fn contains(&self, object: usize, section: usize) -> bool {
        self.live[self.object_starts[object] + section]
    }

    pub fn node(&self, node: usize) -> bool {
        self.live[node]
    }
}

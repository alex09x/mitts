// Mitts Build — ELF linking
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Linker-provided boundaries for identifier-named ELF sections.
use super::Inputs;
use crate::gc::SectionGraph;
use crate::object::Symbol;
use std::collections::{BTreeMap, HashMap};

type SectionId = (usize, usize);

#[derive(Default)]
pub(crate) struct Bounds {
    groups: Vec<Vec<SectionId>>,
    index: HashMap<SectionId, usize>,
    symbols: Vec<((usize, usize), usize)>,
    nodes: Vec<usize>,
}

impl Bounds {
    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    // A live reference to either endpoint must keep every contribution.
    pub(crate) fn connect(&mut self, graph: &mut SectionGraph) {
        for members in &self.groups {
            let node = graph.add_nodes(1);
            self.nodes.push(node);
            for &(oid, sid) in members {
                graph.edge(node, graph.section(oid, sid));
            }
        }
        for &(symbol, idx) in &self.symbols {
            graph.boundary(symbol, self.nodes[idx]);
        }
    }

    pub(crate) fn group(
        &self,
        order: &mut [[Vec<SectionId>; 2]; 3],
        live: Option<&crate::gc::LiveSections>,
    ) -> crate::Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let mut placed = vec![false; self.groups.len()];
        for entries in order.iter_mut().flatten() {
            let mut append = BTreeMap::<usize, Vec<_>>::new();
            entries.retain(|id| {
                let Some(&idx) = self.index.get(id) else {
                    return true;
                };
                if live.is_some_and(|l| !l.node(self.nodes[idx])) {
                    return true;
                }
                append.entry(idx).or_default().push(*id);
                false
            });
            for (idx, members) in append {
                if members.len() != self.groups[idx].len() {
                    return Err("incompatible ELF section boundary contributions".into());
                }
                placed[idx] = true;
                entries.extend(members);
            }
        }
        if placed
            .iter()
            .enumerate()
            .any(|(i, p)| !p && live.is_none_or(|l| l.node(self.nodes[i])))
        {
            return Err("unsupported ELF boundary section layout".into());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Request<'a> {
    start: Option<&'a [u8]>,
    stop: Option<&'a [u8]>,
    sections: Vec<SectionId>,
}

impl<'a> Inputs<'a> {
    pub(crate) fn define_bounds(&mut self) -> crate::Result<Bounds> {
        let mut requests = BTreeMap::<&[u8], Request>::new();
        for name in self.requirements.unresolved_names() {
            let (section, stop) = if let Some(s) = name.strip_prefix(b"__start_") {
                (s, false)
            } else if let Some(s) = name.strip_prefix(b"__stop_") {
                (s, true)
            } else {
                continue;
            };
            if section.is_empty()
                || section[0].is_ascii_digit()
                || !section
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                continue;
            }
            let request = requests.entry(section).or_default();
            if stop {
                request.stop = Some(name)
            } else {
                request.start = Some(name)
            }
        }
        let mut bounds = Bounds::default();
        if requests.is_empty() {
            return Ok(bounds);
        }
        for (oid, obj) in self.objects.iter().enumerate() {
            for (sid, s) in obj.sections.iter().enumerate() {
                if s.allocated() && !s.thread_local() {
                    if let Some(req) = requests.get_mut(s.name) {
                        req.sections.push((oid, sid));
                    }
                }
            }
        }
        for req in requests.into_values() {
            let Some(&first) = req.sections.first() else {
                continue;
            };
            let last = *req.sections.last().unwrap();
            for &(oid, sid) in &req.sections {
                bounds.index.insert((oid, sid), bounds.groups.len());
            }
            for (name, (oid, sid), end) in [(req.start, first, false), (req.stop, last, true)] {
                let Some(name) = name else { continue };
                let obj = &mut self.objects[oid];
                let value = if end { obj.sections[sid].size } else { 0 };
                let index = obj.symbols.len();
                obj.symbols.push(Symbol {
                    name,
                    section: sid as u32,
                    value,
                    size: 0,
                    binding: 1,
                    visibility: 3, // STV_PROTECTED: visible to consumers but not preemptible
                    kind: 0,
                });
                self.requirements.define(name, oid, index, true);
                bounds.symbols.push(((oid, index), bounds.groups.len()));
            }
            bounds.groups.push(req.sections);
        }
        Ok(bounds)
    }
}

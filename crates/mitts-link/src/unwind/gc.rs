/*
 * Mitts Link — ELF unwind reachability for section GC
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{records::Fde, FrameInput, FrameRelocations, Unwind};
use crate::bytes::{index, Result};
use crate::gc::{LiveSections, SectionGraph};
use crate::groups::MEMBER;
use crate::link::LinkSymbols;
use crate::object::{Object, Relocation, EXEC};

impl Unwind {
    pub fn add_gc_edges(
        &mut self,
        graph: &mut SectionGraph,
        symbols: &LinkSymbols<'_, '_>,
    ) -> Result<()> {
        for frames in self
            .inputs
            .chunk_by_mut(|left, right| left.object == right.object)
        {
            register_object_frames(frames, graph, symbols.objects);
        }
        for frames in self
            .inputs
            .chunk_by_mut(|left, right| left.object == right.object)
        {
            let oid = frames[0].object;
            add_object_edges(frames, graph, symbols)
                .map_err(|error| format!(".eh_frame in input object #{}: {error}", oid + 1))?;
        }
        Ok(())
    }

    pub fn retain_live(mut self, live: &LiveSections) -> Option<Self> {
        self.inputs.retain_mut(|input| {
            let live_records = (0..input.records.entries.len())
                .map(|id| input.keeps_record(id) && live.node(input.first_gc_node + id))
                .collect::<Vec<_>>();
            let keep = live.contains(input.object, input.section) || live_records.contains(&true);
            input.live_records = Some(live_records);
            keep
        });
        self.frame_align = self.inputs.iter().map(|input| input.align).max()?;
        Some(self)
    }

    pub fn keeps_relocation(&self, object: usize, relocation: &Relocation) -> bool {
        self.relocations_for(object, relocation.section)
            .is_some_and(|frame| frame.keeps(relocation.offset))
    }

    pub fn relocations_for(&self, object: usize, section: usize) -> Option<FrameRelocations<'_>> {
        let input = self
            .inputs
            .binary_search_by_key(&(object, section), |frame| (frame.object, frame.section))
            .ok()?;
        Some(FrameRelocations(&self.inputs[input]))
    }
}

fn register_object_frames(
    frames: &mut [FrameInput],
    graph: &mut SectionGraph,
    objects: &[Object<'_>],
) {
    let oid = frames[0].object;
    let first = graph.add_nodes(frames.iter().map(|input| input.records.entries.len()).sum());
    let mut next = first;
    for input in &mut *frames {
        input.first_gc_node = next;
        next += input.records.entries.len();
        let section = graph.section(oid, input.section);
        let in_group = objects[oid].sections[input.section].flags & MEMBER != 0;
        let all_records = if in_group {
            graph.attach_reference_node(section)
        } else {
            section
        };
        for (id, record) in input.records.entries.iter().enumerate() {
            if !input.keeps_record(id) {
                continue;
            }
            let node = input.first_gc_node + id;
            // A symbol can point anywhere in the contribution, so an explicit
            // reference or a retain flag keeps all of its records.
            graph.edge(all_records, node);
            if in_group {
                graph.edge(node, section);
            }
            if let Some(fde) = &record.fde {
                graph.edge(node, input.first_gc_node + fde.cie);
            }
        }
    }
}

fn add_object_edges(
    frames: &mut [FrameInput],
    graph: &mut SectionGraph,
    symbols: &LinkSymbols<'_, '_>,
) -> Result<()> {
    let oid = frames[0].object;
    let first = frames[0].first_gc_node;
    let mut anchored = vec![false; frames.iter().map(|input| input.records.entries.len()).sum()];
    let relocations = symbols.objects[oid]
        .relocations
        .tables()
        .iter()
        .filter_map(|table| {
            let input = frames
                .binary_search_by_key(&table.section, |input| input.section)
                .ok()?;
            Some((table, &frames[input]))
        })
        .flat_map(|(table, input)| table.iter().map(move |relocation| (input, relocation)));
    let machine = symbols.objects[oid].header.machine;
    for (input, relocation) in
        relocations.filter(|(_, relocation)| !machine.is_relocation_hint(relocation.kind))
    {
        let offset = index(relocation.offset)?;
        let id = input
            .records
            .record_at(offset)
            .ok_or("unwind relocation has no record")?;
        if !input.keeps_record(id) {
            continue;
        }
        let record = &input.records.entries[id];
        let node = input.first_gc_node + id;
        if let Some(fde) = record.fde.as_ref().filter(|_| offset == record.start + 8) {
            if std::mem::replace(&mut anchored[node - first], true) {
                return Err("multiple relocations on one FDE initial location".into());
            }
            if fde.has_range() {
                let length = (!fde.relocated_length).then_some(fde.length as u64);
                let section = fde_section(graph, symbols, oid, &relocation, length)?;
                graph.edge(section, node);
                graph.edge(node, section);
            } else if let Some(target) = graph.target(symbols, oid, relocation.symbol) {
                graph.edge(node, target);
            }
        } else if let Some(target) = graph.target(symbols, oid, relocation.symbol) {
            graph.edge(node, target);
        }
    }
    for input in frames {
        for (id, record) in input.records.entries.iter().enumerate() {
            let node = input.first_gc_node + id;
            if input.keeps_record(id)
                && record.fde.as_ref().is_some_and(Fde::has_range)
                && !anchored[node - first]
            {
                return Err("--gc-sections needs a relocation on each nonempty FDE".into());
            }
        }
    }
    Ok(())
}

fn fde_section(
    graph: &mut SectionGraph,
    symbols: &LinkSymbols<'_, '_>,
    object: usize,
    relocation: &Relocation,
    length: Option<u64>,
) -> Result<usize> {
    let diagnose =
        "--gc-sections needs each FDE to describe a range in one executable input section";
    let (oid, sid) = symbols
        .definition(object, relocation.symbol)
        .ok_or(diagnose)?;
    let symbol = &symbols.objects[oid].symbols[sid];
    let section = symbol.section as usize;
    let target = symbols.objects[oid]
        .sections
        .get(section)
        .filter(|section| section.allocated() && section.flags & EXEC != 0)
        .ok_or(diagnose)?;
    let node = graph.section(oid, section);
    if let Some(length) = length {
        let end = symbol
            .value
            .checked_add_signed(relocation.addend)
            .and_then(|offset| offset.checked_add(length))
            .filter(|&end| end <= target.size)
            .ok_or(diagnose)?;
        graph.observe_fde_extent(node, end);
    }
    Ok(node)
}

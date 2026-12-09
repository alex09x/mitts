/*
 * Mitts Link — Reachability of Mach-O input sections
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{BTreeMap, HashMap};

use crate::bytes::Result;

use super::compact_unwind::{records::function_range, RECORD_SIZE};
use super::object::{padded, Relocation, SymbolKind};
use super::options::Options;
use super::resolve::{Inputs, Target};

pub(super) struct LiveSections(Vec<Vec<bool>>);

impl LiveSections {
    pub fn new(inputs: &Inputs, options: &Options) -> Result<Self> {
        let mut live = Self(
            inputs
                .objects
                .iter()
                .map(|object| {
                    object
                        .sections
                        .iter()
                        .map(|section| !options.dead_strip && !section.omitted())
                        .collect()
                })
                .collect(),
        );
        if !options.dead_strip {
            return Ok(live);
        }
        let mut work = Vec::new();
        if !options.dylib {
            let Target::Section {
                object, section, ..
            } = inputs.entry(&options.entry)?
            else {
                return Err("Mach-O entry must be a defined text symbol".into());
            };
            live.push(inputs, &mut work, object, section)?;
        }
        for (name, target, weak) in inputs.exports() {
            if inputs.should_export(options, name, weak) {
                if let Target::Section {
                    object, section, ..
                } = target
                {
                    live.push(inputs, &mut work, object, section)?;
                }
            }
        }
        let owned = unwind_owners(inputs)?;
        for (oid, object) in inputs.objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if section.omitted() {
                    continue;
                }
                if section.compact_unwind() {
                    // Kept for its records; each record lives with its function.
                    live.0[oid][sid] = true;
                } else if section.flags & 0x1000_0000 != 0
                    || matches!(section.kind(), 0x9 | 0xa | 0x15)
                    || section.name == padded(b"__eh_frame")
                {
                    live.push(inputs, &mut work, oid, sid)?;
                }
            }
            for symbol in object.symbols.iter().filter(|symbol| symbol.no_dead_strip) {
                if let SymbolKind::Section(sid) = symbol.kind {
                    live.push(inputs, &mut work, oid, sid)?;
                }
            }
        }
        live.follow_unwind(
            inputs,
            &mut work,
            owned.get(&None).map_or(&[], Vec::as_slice),
        )?;
        let image_info = inputs.objects.iter().enumerate().find_map(|(oid, input)| {
            input
                .sections
                .iter()
                .position(|section| {
                    section.name == padded(b"__objc_imageinfo")
                        && section.segment.starts_with(b"__DATA")
                })
                .map(|sid| (oid, sid))
        });
        while let Some((oid, sid)) = work.pop() {
            live.follow_unwind(
                inputs,
                &mut work,
                owned.get(&Some((oid, sid))).map_or(&[], Vec::as_slice),
            )?;
            let section = &inputs.objects[oid].sections[sid];
            if section.name == padded(b"__objc_stubs") {
                if let Some((object, section)) = image_info {
                    live.push(inputs, &mut work, object, section)?;
                }
            }
            for r in &section.relocations {
                if r.kind == 10 {
                    // ARM64_RELOC_ADDEND
                    continue;
                }
                let target = inputs
                    .frame_target(oid, sid, *r)
                    .map_err(|error| format!("{}: {error}", inputs.objects[oid].name))?;
                if let Target::Section {
                    object, section, ..
                } = target
                {
                    live.push(inputs, &mut work, object, section)?;
                }
            }
        }
        Ok(live)
    }

    pub fn contains(&self, object: usize, section: usize) -> bool {
        self.0[object][section]
    }

    fn follow_unwind(
        &mut self,
        inputs: &Inputs,
        work: &mut Vec<(usize, usize)>,
        relocations: &[UnwindReference],
    ) -> Result<()> {
        for &(oid, relocation) in relocations {
            let target = inputs
                .target(oid, relocation)
                .map_err(|error| format!("{}: {error}", inputs.objects[oid].name))?;
            if let Target::Section {
                object, section, ..
            } = target
            {
                self.push(inputs, work, object, section)?;
            }
        }
        Ok(())
    }

    fn push(
        &mut self,
        inputs: &Inputs,
        work: &mut Vec<(usize, usize)>,
        oid: usize,
        sid: usize,
    ) -> Result<()> {
        if inputs.objects[oid].sections[sid].omitted() {
            return Err("live relocation references omitted Mach-O metadata".into());
        }
        if !std::mem::replace(&mut self.0[oid][sid], true) {
            work.push((oid, sid));
        }
        Ok(())
    }
}

type UnwindReference = (usize, Relocation);
type Owners = HashMap<Option<(usize, usize)>, Vec<UnwindReference>>;

/// Personality and LSDA sections named by compact unwind records, keyed by
/// the function's section. Records without a local function are roots.
fn unwind_owners(inputs: &Inputs) -> Result<Owners> {
    let mut owners = Owners::new();
    for (oid, object) in inputs.objects.iter().enumerate() {
        for section in object.sections.iter().filter(|s| s.compact_unwind()) {
            let mut records: BTreeMap<usize, (Option<_>, Vec<_>)> = BTreeMap::new();
            for r in &section.relocations {
                let record = records.entry(r.offset / RECORD_SIZE).or_default();
                let error = |error: String| format!("{}: {error}", object.name);
                if r.offset.is_multiple_of(RECORD_SIZE) {
                    let (function, _) = function_range(inputs, oid, section, *r).map_err(error)?;
                    if let Target::Section {
                        object, section, ..
                    } = function
                    {
                        record.0 = Some((object, section));
                    }
                } else {
                    record.1.push((oid, *r));
                }
            }
            for (owner, targets) in records.into_values() {
                owners.entry(owner).or_default().extend(targets);
            }
        }
    }
    Ok(owners)
}

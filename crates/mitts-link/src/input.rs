/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub(crate) mod bounds;
mod requirements;
mod selection;

use std::collections::{BTreeSet, HashSet};

pub use requirements::SymbolRequirements;

use crate::archive::Archive;
use crate::bytes::Result;
use crate::elf::Machine;
use crate::groups;
use crate::incremental::ProtectedNames;
use crate::input_file::{ArchiveSource, InputFile, MemberPool, PreparedMember};
use crate::object::{Object, UNDEF};
use crate::shared::Library;
use crate::symbol_name::SymbolName;
use crate::unwind::Unwind;

pub struct Inputs<'a> {
    pub objects: Vec<Object<'a>>,
    pub names: Vec<String>,
    pub standalone: Vec<Option<usize>>,
    pub libraries: Vec<Library<'a>>,
    pub requirements: SymbolRequirements<'a>,
    pub protected_names: Option<ProtectedNames>,
    keep_rustc: bool,
    allow_shared: bool,
    machine: Machine,
    chosen_groups: HashSet<&'a [u8]>,
}

#[derive(Default)]
pub struct InputPlan {
    pub runtime_path: Option<(bool, Vec<u8>)>,
    /// `-E` / `--export-dynamic`: a dynamic executable exports its global definitions.
    pub export_dynamic: bool,
    pub machine: Machine,
    pub files: Vec<InputFile>,
    pub entries: Vec<InputEntry>,
}

pub enum InputEntry {
    File(usize),
    Group(Vec<InputEntry>),
}

impl<'a> Inputs<'a> {
    fn extract(
        &mut self,
        path: &str,
        input: &'a InputFile,
        source: &mut ArchiveSource<'a>,
        archive: &Archive<'_>,
        extracted: &mut BTreeSet<usize>,
        pool: &mut MemberPool<'_, '_, 'a>,
    ) -> Result<()> {
        let mut next: BTreeSet<usize> = self
            .requirements
            .pending_names()
            .filter_map(|name| archive.providers(name).and_then(|p| p.first()).copied())
            .collect();
        let mut deferred = BTreeSet::new();
        let mut ready = Vec::<PreparedMember<'a>>::new();
        while let Some(slot) = next.pop_first().or_else(|| {
            std::mem::swap(&mut next, &mut deferred);
            next.pop_first()
        }) {
            let indexed = &archive.index[slot];
            let number = indexed.member;
            if !self.requirements.is_pending(indexed.name) {
                continue;
            }
            if extracted.contains(&number) {
                queue_provider(
                    archive,
                    indexed.name,
                    slot,
                    extracted,
                    &mut next,
                    &mut deferred,
                );
                continue;
            }
            let member = &archive.members[number];
            let name = String::from_utf8_lossy(member.name);
            let mut prepared = take_prepared(&mut ready, number);
            if prepared.is_none() && pool.width > 1 && pool.budget > 0 && !next.is_empty() {
                match source {
                    ArchiveSource::File(file) if !file.has_read_ahead(&member.payload) => {
                        let batch = self.preparation_batch(
                            archive,
                            |number| {
                                !extracted.contains(&number)
                                    && !file.has_read_ahead(&archive.members[number].payload)
                            },
                            number,
                            &next,
                            &ready,
                            pool,
                        );
                        if !batch.is_empty() {
                            ready.extend(pool.prepare(
                                input,
                                file,
                                archive.members.len(),
                                &batch,
                                self.keep_rustc,
                            ));
                            prepared = take_prepared(&mut ready, number);
                        }
                    }
                    _ => {}
                }
            }
            let object = input
                .member(
                    source,
                    archive.members.len(),
                    number,
                    member.payload.clone(),
                    self.keep_rustc,
                    prepared.and_then(PreparedMember::finish),
                )
                .map_err(|e| format!("{name}: {e}"))?;
            let object_index = self.objects.len();
            let mut exports = member
                .exports
                .iter()
                .map(|&slot| archive.index[slot].name)
                .peekable();
            let definitions: Vec<_> = object
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, symbol)| symbol.binding != 0 && symbol.section != UNDEF)
                .map(|(sid, symbol)| {
                    // Archive entries emitted in symbol-table order can reuse
                    // their precomputed hashes and are validated by this match.
                    let name = if let Some(key) = exports
                        .peek()
                        .and_then(|entry| entry.with_matching_bytes(symbol.name))
                    {
                        let _ = exports.next();
                        key
                    } else {
                        self.requirements.hashes().key(symbol.name)
                    };
                    let id = self.requirements.archive_definition(name, object_index);
                    (sid, id)
                })
                .collect();
            for export in exports {
                if !self.requirements.member_defines(export, object_index) {
                    return Err(format!(
                        "{name}: stale archive index for {}",
                        String::from_utf8_lossy(export.bytes),
                    ));
                }
            }
            extracted.insert(number);
            let wanted = self
                .include(format!("{path}({name})"), object, None, Some(&definitions))
                .map_err(|error| format!("{name}: {error}"))?;
            for wanted in wanted {
                queue_provider(archive, wanted, slot, extracted, &mut next, &mut deferred);
            }
            if self.requirements.is_pending(indexed.name) {
                queue_provider(
                    archive,
                    indexed.name,
                    slot,
                    extracted,
                    &mut next,
                    &mut deferred,
                );
            }
        }
        Ok(())
    }

    fn preparation_batch(
        &self,
        archive: &Archive<'_>,
        unprepared: impl Fn(usize) -> bool,
        first: usize,
        next: &BTreeSet<usize>,
        ready: &[PreparedMember<'a>],
        pool: &MemberPool<'_, '_, 'a>,
    ) -> Vec<(usize, std::ops::Range<usize>)> {
        const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
        let limit = pool.budget.min(MAX_BATCH_BYTES);
        let batch_width = pool.width.saturating_sub(ready.len());
        // Wider pools can overlap reads of smaller dependent members.
        let minimum = if pool.width == 8 {
            32 * 1024
        } else {
            256 * 1024
        };
        let payload = archive.members[first].payload.clone();
        let mut total = payload.len();
        if total >= limit || limit < minimum || batch_width < 2 {
            return Vec::new();
        }
        let mut batch = vec![(first, payload)];
        for &slot in next.iter().take(32) {
            let entry = &archive.index[slot];
            if !unprepared(entry.member)
                || batch.iter().any(|(member, _)| *member == entry.member)
                || ready.iter().any(|prepared| prepared.number == entry.member)
                || !self.requirements.is_pending(entry.name)
            {
                continue;
            }
            let payload = archive.members[entry.member].payload.clone();
            if payload.len() > limit - total {
                continue;
            }
            total += payload.len();
            batch.push((entry.member, payload));
            if batch.len() == batch_width {
                break;
            }
        }
        if total < minimum || batch.len() == 1 {
            return Vec::new();
        }
        batch
    }

    fn include(
        &mut self,
        name: String,
        mut object: Object<'a>,
        standalone: Option<usize>,
        archive_definitions: Option<&[(usize, usize)]>,
    ) -> Result<Vec<SymbolName<'a>>> {
        if object.header.machine != self.machine {
            return Err(format!(
                "expected {} ELF input, found {}",
                self.machine.name(),
                object.header.machine.name()
            ));
        }
        if let Some(names) = &mut self.protected_names {
            names.observe_object(&object, standalone.is_some());
        }
        let lost_group = groups::retain_first(
            &mut object.groups,
            &mut object.sections,
            &mut self.chosen_groups,
        );
        let references_to_discarded = if lost_group {
            discarded_references(&object)?
        } else {
            BTreeSet::new()
        };
        let object_index = self.objects.len();
        if let Some(definitions) = archive_definitions {
            for &(sid, id) in definitions {
                let symbol = &object.symbols[sid];
                if !object.discards_symbol(symbol) {
                    self.requirements
                        .define_id(id, object_index, sid, symbol.binding == 1);
                }
            }
        } else {
            for (sid, symbol) in object.symbols.iter().enumerate() {
                if symbol.binding != 0 && symbol.section != UNDEF && !object.discards_symbol(symbol)
                {
                    self.requirements
                        .define(symbol.name, object_index, sid, symbol.binding == 1);
                }
            }
        }
        let mut new = Vec::new();
        for (sid, symbol) in object.symbols.iter().enumerate() {
            if symbol.binding == 0
                || (symbol.section != UNDEF && !references_to_discarded.contains(&sid))
            {
                continue;
            }
            if let Some(name) = self.requirements.require_from_object(
                symbol.name,
                symbol.binding == 1,
                symbol.visibility != 0,
                &self.libraries,
            ) {
                new.push(name);
            }
        }
        self.names.push(name);
        self.objects.push(object);
        self.standalone.push(standalone);
        Ok(new)
    }
}

fn take_prepared<'a>(
    members: &mut Vec<PreparedMember<'a>>,
    number: usize,
) -> Option<PreparedMember<'a>> {
    members
        .iter()
        .position(|entry| entry.number == number)
        .map(|index| members.swap_remove(index))
}

fn discarded_references(object: &Object<'_>) -> Result<BTreeSet<usize>> {
    let candidates = object
        .relocations
        .tables()
        .iter()
        .filter(|table| !object.sections[table.section].discarded)
        .flat_map(|table| table.iter())
        .filter(|relocation| {
            relocation.kind != 0 && object.discards_symbol(&object.symbols[relocation.symbol])
        });
    let frames = if candidates
        .clone()
        .any(|relocation| object.sections[relocation.section].name == b".eh_frame")
    {
        Unwind::collect(std::slice::from_ref(object), None)?
    } else {
        None
    };
    Ok(candidates
        .filter(|relocation| {
            object.sections[relocation.section].name != b".eh_frame"
                || frames
                    .as_ref()
                    .is_some_and(|unwind| unwind.keeps_relocation(0, relocation))
        })
        .map(|relocation| relocation.symbol)
        .collect())
}

fn queue_provider(
    archive: &Archive<'_>,
    name: SymbolName<'_>,
    slot: usize,
    extracted: &BTreeSet<usize>,
    next: &mut BTreeSet<usize>,
    deferred: &mut BTreeSet<usize>,
) {
    let Some(providers) = archive.providers(name) else {
        return;
    };
    let forward = providers.partition_point(|&provider| provider <= slot);
    let available = |&&provider: &&usize| !extracted.contains(&archive.index[provider].member);
    if let Some(&provider) = providers[forward..].iter().find(available) {
        next.insert(provider);
    } else if let Some(&provider) = providers[..forward].iter().find(available) {
        // Finish scanning the index before revisiting earlier entries.
        deferred.insert(provider);
    }
}

/*
 * Mitts Build — COFF COMDAT section selection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{HashMap, VecDeque};

use crate::bytes::Result;
use crate::coff::Object;

const COMDAT: u32 = 0x0000_1000;
const ASSOCIATIVE: u8 = 5;

pub(super) fn select(objects: &[Object<'_>]) -> Result<Vec<Vec<bool>>> {
    let mut live = objects
        .iter()
        .map(|object| vec![true; object.sections.len()])
        .collect::<Vec<_>>();
    let mut chosen = HashMap::<&[u8], (usize, usize, u8)>::new();
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if section.characteristics & COMDAT == 0 {
                continue;
            }
            let info = section
                .comdat
                .ok_or("COFF COMDAT section has no selection record")?;
            if info.selection == ASSOCIATIVE {
                continue;
            }
            let Some(signature) = object
                .symbols
                .iter()
                .flatten()
                .find(|symbol| {
                    symbol.storage_class == 2
                        && usize::try_from(symbol.section).ok() == Some(sid + 1)
                        && symbol.value == 0
                })
                .map(|symbol| symbol.name)
            else {
                // A section with only local definitions cannot conflict by name
                // with a section in another object. Keep that contribution.
                continue;
            };
            if let Some(&(old_object, old_section, selection)) = chosen.get(signature) {
                if selection != info.selection {
                    return Err(format!(
                        "conflicting COFF COMDAT selection for {}",
                        String::from_utf8_lossy(signature)
                    ));
                }
                let previous = &objects[old_object].sections[old_section];
                match selection {
                    1 => {
                        return Err(format!(
                            "duplicate COFF COMDAT {}",
                            String::from_utf8_lossy(signature)
                        ))
                    }
                    2 => live[oid][sid] = false,
                    3 if previous.size == section.size => live[oid][sid] = false,
                    3 => return Err("COFF COMDAT sections differ in size".into()),
                    6 if previous.size >= section.size => live[oid][sid] = false,
                    6 => {
                        live[old_object][old_section] = false;
                        chosen.insert(signature, (oid, sid, selection));
                    }
                    4 => return Err("duplicate exact-match COFF COMDAT is unsupported".into()),
                    _ => return Err(format!("unsupported COFF COMDAT selection {selection}")),
                }
            } else {
                if !matches!(info.selection, 1 | 2 | 3 | 4 | 6) {
                    return Err(format!(
                        "unsupported COFF COMDAT selection {}",
                        info.selection
                    ));
                }
                chosen.insert(signature, (oid, sid, info.selection));
            }
        }
    }
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            let Some(info) = section.comdat.filter(|info| info.selection == ASSOCIATIVE) else {
                continue;
            };
            let mut parent = info.associative_section as usize;
            let mut depth = 0;
            loop {
                if parent == 0 || parent > object.sections.len() || parent == sid + 1 {
                    return Err("invalid associative COFF COMDAT section".into());
                }
                let leader = &object.sections[parent - 1];
                if leader.characteristics & COMDAT == 0 {
                    return Err("associative COFF COMDAT leader is not COMDAT".into());
                }
                if let Some(next) = leader.comdat.filter(|info| info.selection == ASSOCIATIVE) {
                    parent = next.associative_section as usize;
                    depth += 1;
                    if depth >= object.sections.len() {
                        return Err("cyclic associative COFF COMDAT".into());
                    }
                } else {
                    live[oid][sid] = live[oid][parent - 1];
                    break;
                }
            }
        }
    }
    Ok(live)
}

pub(super) fn garbage_collect(
    objects: &[Object<'_>],
    selected: &mut [Vec<bool>],
    entry: &[u8],
    forced: &[Vec<u8>],
    aliases: &super::aliases::Aliases,
    imports: Option<&super::imports::Table<'_>>,
) -> Result<()> {
    let mut definitions = HashMap::<&[u8], (usize, usize)>::new();
    let mut reachable = objects
        .iter()
        .map(|object| vec![false; object.sections.len()])
        .collect::<Vec<_>>();
    let mut queue = VecDeque::new();
    for (oid, object) in objects.iter().enumerate() {
        for symbol in object.symbols.iter().flatten() {
            if symbol.storage_class == 2
                && symbol.section > 0
                && selected[oid][(symbol.section - 1) as usize]
            {
                definitions.insert(symbol.name, (oid, (symbol.section - 1) as usize));
            }
        }
        for (sid, section) in object.sections.iter().enumerate() {
            if selected[oid][sid]
                && section.characteristics & COMDAT == 0
                && !super::codeview::is_section(section.name)
            {
                queue.push_back((oid, sid));
            }
        }
    }
    super::aliases::add_definitions(aliases, &mut definitions, imports)?;
    if !entry.is_empty() {
        let entry = definitions
            .get(entry)
            .copied()
            .ok_or("missing COFF entry symbol")?;
        queue.push_back(entry);
    }
    for name in forced {
        if let Some(&section) = definitions.get(name.as_slice()) {
            queue.push_back(section);
        }
    }
    while let Some((oid, sid)) = queue.pop_front() {
        if reachable[oid][sid] {
            continue;
        }
        reachable[oid][sid] = true;
        let object = &objects[oid];
        let section = &object.sections[sid];
        if let Some(info) = section.comdat.filter(|info| info.selection == ASSOCIATIVE) {
            queue.push_back((oid, info.associative_section as usize - 1));
        }
        for (child, section) in object.sections.iter().enumerate() {
            if selected[oid][child]
                && section.comdat.is_some_and(|info| {
                    info.selection == ASSOCIATIVE && info.associative_section as usize == sid + 1
                })
            {
                queue.push_back((oid, child));
            }
        }
        for relocation in &section.relocations {
            let target = relocation_target(
                oid,
                relocation.symbol,
                objects,
                selected,
                &definitions,
                imports,
            )?;
            if let Some(target) = target {
                queue.push_back(target);
            }
        }
    }
    for (sections, reachable) in selected.iter_mut().zip(reachable) {
        for (selected, reachable) in sections.iter_mut().zip(reachable) {
            *selected &= reachable;
        }
    }
    Ok(())
}

fn relocation_target(
    oid: usize,
    mut index: usize,
    objects: &[Object<'_>],
    selected: &[Vec<bool>],
    definitions: &HashMap<&[u8], (usize, usize)>,
    imports: Option<&super::imports::Table<'_>>,
) -> Result<Option<(usize, usize)>> {
    let object = &objects[oid];
    for _ in 0..=object.symbols.len() {
        let symbol = object
            .symbols
            .get(index)
            .and_then(Option::as_ref)
            .ok_or("invalid COFF relocation symbol")?;
        if symbol.section > 0 && selected[oid][(symbol.section - 1) as usize] {
            return Ok(Some((oid, (symbol.section - 1) as usize)));
        }
        if matches!(symbol.storage_class, 2 | 105) {
            if let Some(target) = definitions.get(symbol.name) {
                return Ok(Some(*target));
            }
            if imports.is_some_and(|imports| imports.contains(symbol.name)) {
                return Ok(None);
            }
        }
        match symbol.weak_fallback {
            Some(fallback) => index = fallback,
            None => return Ok(None),
        }
    }
    Err("cyclic COFF weak external aliases".into())
}

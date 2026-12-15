/*
 * Mitts Build — COFF input section layout in a PE image
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;

use crate::bytes::Result;
use crate::coff::Object;

use super::image::{
    align, CODE, EXECUTE, FILE_ALIGN, INITIALIZED, READ, UNINITIALIZED, VIRTUAL_ALIGN, WRITE,
};
use crate::pe::placement::Placement;

pub(super) struct Segment {
    pub name: Vec<u8>,
    pub flags: u32,
    pub place: Placement,
}

pub(super) struct Group {
    name: Vec<u8>,
    permissions: u32,
    zero_fill: bool,
    tls: bool,
    pub members: Vec<(usize, usize)>,
}

pub(super) struct Layout {
    pub segments: Vec<Segment>,
    pub placements: Vec<Vec<Option<Placement>>>,
    pub file_end: u32,
    pub virtual_end: u32,
}

pub(super) fn groups(
    objects: &[Object<'_>],
    live: &[Vec<bool>],
    merges: &[super::merge::Rule],
) -> Result<Vec<Group>> {
    super::merge::validate(merges)?;
    type Class = (u32, bool, bool);
    let mut raw = Vec::<(usize, usize, Class, Option<Vec<u8>>)>::new();
    for (oid, object) in objects.iter().enumerate() {
        let mut referenced = vec![false; object.sections.len()];
        for symbol in object
            .symbols
            .iter()
            .flatten()
            .filter(|symbol| symbol.storage_class == 2)
        {
            if let Ok(section) = usize::try_from(symbol.section) {
                if section > 0 {
                    referenced[section - 1] = true;
                }
            }
        }
        for relocation in object
            .sections
            .iter()
            .flat_map(|section| &section.relocations)
        {
            if let Some(symbol) = &object.symbols[relocation.symbol] {
                if let Ok(section) = usize::try_from(symbol.section) {
                    if section > 0 {
                        referenced[section - 1] = true;
                    }
                }
            }
        }
        for (sid, section) in object.sections.iter().enumerate() {
            if !live[oid][sid]
                || section.characteristics & (CODE | INITIALIZED | UNINITIALIZED) == 0
                || super::codeview::is_section(section.name)
            {
                continue;
            }
            if section.size == 0
                && section.data.is_empty()
                && section.relocations.is_empty()
                && !referenced[sid]
            {
                continue;
            }
            let permissions = section.characteristics & (READ | WRITE | EXECUTE);
            if permissions == 0 || permissions & (WRITE | EXECUTE) == (WRITE | EXECUTE) {
                return Err("unsupported COFF section memory permissions".into());
            }
            let tls = is_tls(section.name);
            let zero_fill =
                !tls && section.characteristics & UNINITIALIZED != 0 && section.data.is_empty();
            let permissions = if tls { READ | WRITE } else { permissions };
            let base = section
                .name
                .split(|&byte| byte == b'$')
                .next()
                .unwrap_or_default();
            let destination = super::merge::destination(merges, base)?.map(<[u8]>::to_vec);
            raw.push((oid, sid, (permissions, zero_fill, tls), destination));
        }
    }
    let mut target_classes = BTreeMap::<Vec<u8>, Class>::new();
    for (oid, sid, class, destination) in &raw {
        if let Some(destination) = destination {
            let base = objects[*oid].sections[*sid]
                .name
                .split(|&byte| byte == b'$')
                .next()
                .unwrap_or_default();
            if base == destination.as_slice()
                && target_classes
                    .insert(destination.clone(), *class)
                    .is_some_and(|old| old != *class)
            {
                return Err("COFF merge target has incompatible section attributes".into());
            }
        }
    }
    for (_, _, class, destination) in &raw {
        if let Some(destination) = destination {
            target_classes.entry(destination.clone()).or_insert(*class);
        }
    }
    let mut grouped = BTreeMap::<(u32, bool, bool, Vec<u8>), (bool, Vec<(usize, usize)>)>::new();
    for (oid, sid, original, destination) in raw {
        let merged = destination.is_some();
        let class = destination
            .as_ref()
            .map_or(original, |name| target_classes[name]);
        if merged && class.1 && !objects[oid].sections[sid].data.is_empty() {
            return Err("cannot merge initialized data into an uninitialized COFF section".into());
        }
        let name = destination.unwrap_or_else(|| {
            let base = objects[oid].sections[sid]
                .name
                .split(|&byte| byte == b'$')
                .next()
                .unwrap_or_default();
            if base == b".pdata" {
                // The sorted exception table is emitted separately as .pdata.
                canonical_name(class).to_vec()
            } else {
                base.to_vec()
            }
        });
        if name.is_empty() {
            return Err(format!(
                "unsupported PE output section name: {}",
                String::from_utf8_lossy(&name)
            ));
        }
        let entry = grouped
            .entry((class.0, class.1, class.2, name))
            .or_default();
        entry.0 |= merged;
        entry.1.push((oid, sid));
    }
    let mut groups = Vec::with_capacity(grouped.len());
    for ((permissions, zero_fill, tls, name), (merged, mut members)) in grouped {
        members.sort_by(|left, right| {
            let a = objects[left.0].sections[left.1].name;
            let b = objects[right.0].sections[right.1].name;
            let priority = |section: &[u8]| {
                usize::from(
                    merged && section.split(|&byte| byte == b'$').next() != Some(name.as_slice()),
                )
            };
            priority(a).cmp(&priority(b)).then_with(|| {
                objects[left.0].sections[left.1]
                    .name
                    .cmp(objects[right.0].sections[right.1].name)
            })
        });
        groups.push(Group {
            name,
            permissions,
            zero_fill,
            tls,
            members,
        });
    }
    Ok(groups)
}

fn canonical_name((permissions, zero_fill, tls): (u32, bool, bool)) -> &'static [u8] {
    if tls {
        b".tls"
    } else if zero_fill {
        b".bss"
    } else if permissions & EXECUTE != 0 {
        b".text"
    } else if permissions & WRITE != 0 {
        b".data"
    } else {
        b".rdata"
    }
}

pub(super) fn place(objects: &[Object<'_>], groups: &[Group], header_size: u32) -> Result<Layout> {
    let mut placements = objects
        .iter()
        .map(|object| vec![None; object.sections.len()])
        .collect::<Vec<_>>();
    let mut segments = Vec::new();
    let mut file = header_size;
    let mut address = VIRTUAL_ALIGN;
    for (output_index, group) in groups.iter().enumerate() {
        let permissions = group.permissions;
        let zero_fill = group.zero_fill;
        let flags = if group.tls {
            INITIALIZED | permissions
        } else if zero_fill {
            UNINITIALIZED | permissions
        } else if permissions & EXECUTE != 0 {
            CODE | permissions
        } else {
            INITIALIZED | permissions
        };
        let mut cursor = 0u32;
        for &(oid, sid) in &group.members {
            let section = &objects[oid].sections[sid];
            let alignment_code = (section.characteristics >> 20) & 0xf;
            if alignment_code > 13 {
                return Err("unsupported COFF section alignment".into());
            }
            let alignment = if alignment_code == 0 {
                1
            } else {
                1 << (alignment_code - 1)
            };
            cursor = align(cursor, alignment)?;
            let size = section
                .size
                .max(u32::try_from(section.data.len()).map_err(|_| "COFF section too large")?);
            let rva = address.checked_add(cursor).ok_or("PE address overflows")?;
            let offset = file.checked_add(cursor).ok_or("PE file offset overflows")?;
            placements[oid][sid] = Some(Placement {
                rva,
                file: offset as usize,
                size,
                raw_size: if zero_fill { 0 } else { size },
                section: u16::try_from(output_index + 1)
                    .map_err(|_| "too many PE output sections")?,
            });
            cursor = cursor
                .checked_add(size)
                .ok_or("PE section size overflows")?;
        }
        let raw_size = if zero_fill {
            0
        } else {
            align(cursor, FILE_ALIGN)?
        };
        segments.push(Segment {
            name: group.name.clone(),
            flags,
            place: Placement {
                rva: address,
                file: file as usize,
                size: cursor,
                raw_size,
                section: u16::try_from(output_index + 1)
                    .map_err(|_| "too many PE output sections")?,
            },
        });
        file = file.checked_add(raw_size).ok_or("PE file size overflows")?;
        address = align(
            address
                .checked_add(cursor.max(1))
                .ok_or("PE address overflows")?,
            VIRTUAL_ALIGN,
        )?;
    }
    Ok(Layout {
        segments,
        placements,
        file_end: file,
        virtual_end: address,
    })
}

pub(super) fn has_tls(objects: &[Object<'_>], live: &[Vec<bool>]) -> bool {
    objects.iter().enumerate().any(|(oid, object)| {
        object
            .sections
            .iter()
            .enumerate()
            .any(|(sid, section)| live[oid][sid] && is_tls(section.name))
    })
}

pub(super) fn tls_alignment(objects: &[Object<'_>], live: &[Vec<bool>]) -> u32 {
    let mut alignment = 5;
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if live[oid][sid] && is_tls(section.name) {
                alignment = alignment.max((section.characteristics >> 20) & 0xf);
            }
        }
    }
    alignment
}

fn is_tls(name: &[u8]) -> bool {
    name == b".tls" || name.starts_with(b".tls$")
}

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
    align, Placement, CODE, EXECUTE, FILE_ALIGN, INITIALIZED, READ, UNINITIALIZED, VIRTUAL_ALIGN,
    WRITE,
};

pub(super) struct Segment {
    pub name: &'static [u8],
    pub flags: u32,
    pub place: Placement,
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
) -> Result<Vec<Vec<(usize, usize)>>> {
    let mut groups = BTreeMap::<(u32, bool, bool), Vec<(usize, usize)>>::new();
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
            groups
                .entry((permissions, zero_fill, tls))
                .or_default()
                .push((oid, sid));
        }
    }
    let mut groups = groups.into_values().collect::<Vec<_>>();
    for group in &mut groups {
        group.sort_by(|left, right| {
            objects[left.0].sections[left.1]
                .name
                .cmp(objects[right.0].sections[right.1].name)
        });
    }
    Ok(groups)
}

pub(super) fn place(
    objects: &[Object<'_>],
    groups: &[Vec<(usize, usize)>],
    header_size: u32,
) -> Result<Layout> {
    let mut placements = objects
        .iter()
        .map(|object| vec![None; object.sections.len()])
        .collect::<Vec<_>>();
    let mut segments = Vec::new();
    let mut file = header_size;
    let mut address = VIRTUAL_ALIGN;
    for group in groups {
        let first = &objects[group[0].0].sections[group[0].1];
        let tls = is_tls(first.name);
        let permissions = if tls {
            READ | WRITE
        } else {
            first.characteristics & (READ | WRITE | EXECUTE)
        };
        let zero_fill = !tls && first.characteristics & UNINITIALIZED != 0 && first.data.is_empty();
        let (name, flags) = if tls {
            (b".tls".as_slice(), INITIALIZED | permissions)
        } else if zero_fill {
            (b".bss".as_slice(), UNINITIALIZED | permissions)
        } else if permissions & EXECUTE != 0 {
            (b".text".as_slice(), CODE | permissions)
        } else if permissions & WRITE != 0 {
            (b".data".as_slice(), INITIALIZED | permissions)
        } else {
            (b".rdata".as_slice(), INITIALIZED | permissions)
        };
        let mut cursor = 0u32;
        for &(oid, sid) in group {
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
            name,
            flags,
            place: Placement {
                rva: address,
                file: file as usize,
                size: cursor,
                raw_size,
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

fn is_tls(name: &[u8]) -> bool {
    name == b".tls" || name.starts_with(b".tls$")
}

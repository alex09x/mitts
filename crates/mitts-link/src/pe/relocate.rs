/*
 * Mitts Build — AMD64 COFF relocations
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use crate::bytes::{range, Result};
use crate::coff::Object;

use super::segments::Segment;
use crate::pe::placement::Placement;

pub(super) fn base_relocations(
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
    extra: &[u32],
) -> Result<Vec<u8>> {
    let mut sites = extra.to_vec();
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            let Some(place) = placements[oid][sid] else {
                continue;
            };
            for relocation in section
                .relocations
                .iter()
                .filter(|relocation| relocation.kind == 1)
            {
                range(relocation.offset as usize, 8, section.data.len())?;
                sites.push(
                    place
                        .rva
                        .checked_add(relocation.offset)
                        .ok_or("PE base relocation overflows")?,
                );
            }
        }
    }
    sites.sort_unstable();
    if sites.windows(2).any(|pair| pair[1] - pair[0] < 8) {
        return Err("overlapping PE base relocations".into());
    }
    let mut bytes = Vec::new();
    for group in sites.chunk_by(|left, right| left / 4096 == right / 4096) {
        let page = group[0] & !4095;
        let entries = group.len() + group.len() % 2;
        let size =
            u32::try_from(8 + entries * 2).map_err(|_| "PE base relocation block overflows")?;
        bytes.extend_from_slice(&page.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        for site in group {
            let entry = 0xa000u16 | (site - page) as u16;
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        if group.len() % 2 != 0 {
            bytes.extend_from_slice(&0u16.to_le_bytes());
        }
    }
    Ok(bytes)
}

pub(super) fn apply(
    image: &mut [u8],
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
    definitions: &HashMap<&[u8], (usize, usize)>,
    imports: &HashMap<Vec<u8>, u32>,
    segments: &[Segment],
    image_base: u64,
) -> Result<()> {
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            let Some(place) = placements[oid][sid] else {
                continue;
            };
            for relocation in &section.relocations {
                if relocation.kind == 0 {
                    continue;
                }
                let width = match relocation.kind {
                    1 => 8,
                    2..=9 | 11 => 4,
                    10 => 2,
                    kind => return Err(format!("unsupported AMD64 COFF relocation {kind:#x}")),
                };
                let offset = relocation.offset as usize;
                range(offset, width, section.data.len())?;
                let site = place
                    .file
                    .checked_add(offset)
                    .ok_or("COFF relocation overflows")?;
                let dest = range(site, width, image.len())?;
                let (rva, output_section) = symbol_rva(
                    objects,
                    placements,
                    definitions,
                    imports,
                    oid,
                    relocation.symbol,
                )
                .map_err(|error| {
                    let owner = object
                        .symbols
                        .iter()
                        .flatten()
                        .filter(|symbol| {
                            symbol.storage_class == 2
                                && symbol.section == sid as i32 + 1
                                && symbol.value <= relocation.offset
                        })
                        .max_by_key(|symbol| symbol.value);
                    match owner {
                        Some(symbol) => format!(
                            "{error} (referenced by {} in {})",
                            String::from_utf8_lossy(symbol.name),
                            String::from_utf8_lossy(section.name)
                        ),
                        None => format!(
                            "{error} (referenced in {})",
                            String::from_utf8_lossy(section.name)
                        ),
                    }
                })?;
                let addend = if width == 8 {
                    i64::from_le_bytes(image[dest.clone()].try_into().unwrap()) as i128
                } else if width == 2 {
                    i16::from_le_bytes(image[dest.clone()].try_into().unwrap()) as i128
                } else {
                    i32::from_le_bytes(image[dest.clone()].try_into().unwrap()) as i128
                };
                let value = match relocation.kind {
                    1 | 2 => i128::from(image_base) + i128::from(rva) + addend,
                    3 => i128::from(rva) + addend,
                    10 | 11 => {
                        let found = output_section
                            .and_then(|section| {
                                let index = usize::from(section).checked_sub(1)?;
                                segments.get(index).map(|segment| (index, segment))
                            })
                            .or_else(|| {
                                segments.iter().enumerate().find(|(_, segment)| {
                                    rva >= u64::from(segment.place.rva)
                                        && rva
                                            < u64::from(segment.place.rva)
                                                + u64::from(segment.place.size)
                                })
                            });
                        let (index, segment) = found.ok_or_else(|| {
                            let symbol = object.symbols[relocation.symbol].as_ref().unwrap();
                            format!("COFF section-relative relocation for {} at RVA {rva:#x} has no output section", String::from_utf8_lossy(symbol.name))
                        })?;
                        if relocation.kind == 10 {
                            (index as i128 + 1) + addend
                        } else {
                            i128::from(rva - u64::from(segment.place.rva)) + addend
                        }
                    }
                    kind @ 4..=9 => {
                        let displacement = i128::from(place.rva)
                            + i128::from(relocation.offset)
                            + 4
                            + i128::from(kind - 4);
                        i128::from(rva) + addend - displacement
                    }
                    _ => unreachable!(),
                };
                if width == 8 {
                    let value = u64::try_from(value).map_err(|_| "COFF address overflows")?;
                    image[dest].copy_from_slice(&value.to_le_bytes());
                } else if width == 2 {
                    let value = u16::try_from(value).map_err(|_| "COFF section index overflows")?;
                    image[dest].copy_from_slice(&value.to_le_bytes());
                } else if (4..=9).contains(&relocation.kind) {
                    let value =
                        i32::try_from(value).map_err(|_| "COFF branch displacement overflows")?;
                    image[dest].copy_from_slice(&value.to_le_bytes());
                } else {
                    let value = u32::try_from(value).map_err(|_| "COFF address overflows")?;
                    image[dest].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    Ok(())
}

pub(super) fn symbol_rva(
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
    definitions: &HashMap<&[u8], (usize, usize)>,
    imports: &HashMap<Vec<u8>, u32>,
    oid: usize,
    mut sid: usize,
) -> Result<(u64, Option<u16>)> {
    let object = &objects[oid];
    for _ in 0..=object.symbols.len() {
        let reference = object
            .symbols
            .get(sid)
            .and_then(Option::as_ref)
            .ok_or("invalid COFF relocation symbol")?;
        let resolved = if reference.section > 0 {
            if placements[oid][(reference.section - 1) as usize].is_some() {
                Some((oid, sid))
            } else if reference.storage_class == 2 {
                definitions.get(reference.name).copied()
            } else {
                let section = &object.sections[(reference.section - 1) as usize];
                return Err(format!(
                    "COFF relocation targets discarded local symbol {} in {}",
                    String::from_utf8_lossy(reference.name),
                    String::from_utf8_lossy(section.name),
                ));
            }
        } else if reference.section == 0 {
            if let Some(rva) = imports.get(reference.name) {
                return Ok((u64::from(*rva), None));
            }
            definitions.get(reference.name).copied()
        } else {
            return Err("unsupported absolute or debug COFF symbol".into());
        };
        if let Some((target_object, target_symbol)) = resolved {
            let symbol = objects[target_object].symbols[target_symbol]
                .as_ref()
                .unwrap();
            let place = placements[target_object][(symbol.section - 1) as usize]
                .ok_or("COFF relocation targets a non-loadable section")?;
            if symbol.value > place.size {
                return Err("COFF symbol is outside its section".into());
            }
            return Ok((
                u64::from(place.rva) + u64::from(symbol.value),
                Some(place.section),
            ));
        }
        if let Some(fallback) = reference.weak_fallback {
            sid = fallback;
        } else {
            return Err(format!(
                "undefined COFF symbol {}",
                String::from_utf8_lossy(reference.name)
            ));
        }
    }
    Err("cyclic COFF weak external aliases".into())
}

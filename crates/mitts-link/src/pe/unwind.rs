/*
 * Mitts Build — AMD64 PE exception table
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use crate::coff::Object;
use crate::pe::placement::Placement;

pub(super) fn size(objects: &[Object<'_>], live: &[Vec<bool>]) -> Result<u32> {
    objects
        .iter()
        .enumerate()
        .try_fold(0u32, |sum, (oid, object)| {
            object
                .sections
                .iter()
                .enumerate()
                .try_fold(sum, |sum, (sid, section)| {
                    if !live[oid][sid] || !is_exception_section(section.name) {
                        return Ok(sum);
                    }
                    if section.data.len() != section.size as usize
                        || !section.size.is_multiple_of(12)
                    {
                        return Err("invalid AMD64 COFF exception table");
                    }
                    sum.checked_add(section.size)
                        .ok_or("PE exception table overflows")
                })
        })
        .map_err(Into::into)
}

pub(super) fn write(
    bytes: &mut [u8],
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
    place: Placement,
) -> Result<()> {
    let mut records = Vec::<[u8; 12]>::new();
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if !is_exception_section(section.name) {
                continue;
            }
            let Some(input) = placements[oid][sid] else {
                continue;
            };
            let end = input
                .file
                .checked_add(input.size as usize)
                .ok_or("PE exception table overflows")?;
            let (entries, tail) = bytes[input.file..end].as_chunks::<12>();
            if !tail.is_empty() {
                return Err("invalid AMD64 COFF exception table".into());
            }
            records.extend_from_slice(entries);
        }
    }
    records.sort_unstable_by_key(|record| u32::from_le_bytes(record[..4].try_into().unwrap()));
    for (index, record) in records.iter().enumerate() {
        let start = place.file + index * 12;
        bytes[start..start + 12].copy_from_slice(record);
    }
    Ok(())
}

fn is_exception_section(name: &[u8]) -> bool {
    name == b".pdata" || name.starts_with(b".pdata$")
}

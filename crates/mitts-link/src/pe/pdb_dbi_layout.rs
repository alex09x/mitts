/*
 * Mitts Link — PDB section maps and contributions
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) struct Section {
    pub size: u32,
    pub characteristics: u32,
}

pub(super) struct Contribution {
    pub section: u16,
    pub offset: u32,
    pub size: u32,
    pub characteristics: u32,
    pub module: u16,
}

#[derive(Default)]
pub(super) struct Layout {
    pub contributions: Vec<u8>,
    pub section_map: Vec<u8>,
    pub debug_headers: Vec<u8>,
    pub first_contributions: Vec<Option<[u8; 28]>>,
    pub publics: Option<u16>,
    pub symbols: Option<u16>,
}

pub(super) fn build(
    sections: &[Section],
    contributions: &[Contribution],
    modules: usize,
    headers_stream: u16,
) -> Result<Layout> {
    if headers_stream == u16::MAX {
        return Err("invalid PDB section header stream".into());
    }
    if modules > usize::from(u16::MAX) {
        return Err("too many PDB modules".into());
    }
    let count = u16::try_from(
        sections
            .len()
            .checked_add(1)
            .ok_or("PDB section count overflows")?,
    )
    .map_err(|_| "too many PDB sections")?;
    let mut section_map = Vec::new();
    section_map.extend(count.to_le_bytes());
    section_map.extend(count.to_le_bytes());
    for (index, section) in sections.iter().enumerate() {
        let flags = 0x108u16
            | u16::from(section.characteristics & 0x4000_0000 != 0)
            | (u16::from(section.characteristics & 0x8000_0000 != 0) << 1)
            | (u16::from(section.characteristics & 0x2000_0000 != 0) << 2);
        entry(&mut section_map, flags, index as u16 + 1, section.size);
    }
    entry(&mut section_map, 0x208, count, u32::MAX);
    let mut data = Vec::new();
    let mut first_contributions = vec![None; modules];
    if !contributions.is_empty() {
        data.extend(0xf12eba2du32.to_le_bytes());
        for part in contributions {
            let section = part
                .section
                .checked_sub(1)
                .and_then(|index| sections.get(index as usize))
                .ok_or("invalid PDB contribution section")?;
            if usize::from(part.module) >= modules
                || i32::try_from(part.offset).is_err()
                || i32::try_from(part.size).is_err()
                || part
                    .offset
                    .checked_add(part.size)
                    .is_none_or(|end| end > section.size)
            {
                return Err("invalid PDB section contribution".into());
            }
            let start = data.len();
            data.extend(part.section.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(part.offset.to_le_bytes());
            data.extend(part.size.to_le_bytes());
            data.extend(part.characteristics.to_le_bytes());
            data.extend(part.module.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(0u64.to_le_bytes());
            if first_contributions[usize::from(part.module)].is_none() {
                first_contributions[usize::from(part.module)] =
                    Some(data[start..start + 28].try_into().unwrap());
            }
        }
    }
    let mut debug_headers = Vec::new();
    for index in 0..11 {
        debug_headers.extend(if index == 5 { headers_stream } else { u16::MAX }.to_le_bytes());
    }
    Ok(Layout {
        contributions: data,
        section_map,
        debug_headers,
        first_contributions,
        publics: None,
        symbols: None,
    })
}

fn entry(out: &mut Vec<u8>, flags: u16, frame: u16, size: u32) {
    out.extend(flags.to_le_bytes());
    out.extend(0u16.to_le_bytes()); // overlay
    out.extend(0u16.to_le_bytes()); // group
    out.extend(frame.to_le_bytes());
    out.extend(u16::MAX.to_le_bytes());
    out.extend(u16::MAX.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(size.to_le_bytes());
}

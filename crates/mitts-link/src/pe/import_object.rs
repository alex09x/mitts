/*
 * Mitts Link — COFF import descriptor objects
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::Result;

struct Section<'a> {
    name: &'a [u8; 8],
    data: Vec<u8>,
    flags: u32,
    relocs: Vec<(u32, u32)>,
}

struct Symbol {
    name: Vec<u8>,
    section: i16,
    class: u8,
}

fn symbol(name: &[u8], section: i16, class: u8) -> Symbol {
    Symbol {
        name: name.to_vec(),
        section,
        class,
    }
}

fn object(sections: Vec<Section<'_>>, symbols: Vec<Symbol>) -> Result<Vec<u8>> {
    let mut strings = vec![0; 4];
    let mut encoded_symbols = Vec::new();
    for symbol in &symbols {
        if symbol.name.len() <= 8 {
            let mut name = [0; 8];
            name[..symbol.name.len()].copy_from_slice(&symbol.name);
            encoded_symbols.extend(name);
        } else {
            encoded_symbols.extend(0u32.to_le_bytes());
            encoded_symbols.extend(
                u32::try_from(strings.len())
                    .map_err(|_| "COFF string table too large")?
                    .to_le_bytes(),
            );
            strings.extend(&symbol.name);
            strings.push(0);
        }
        encoded_symbols.extend(0u32.to_le_bytes());
        encoded_symbols.extend(symbol.section.to_le_bytes());
        encoded_symbols.extend(0u16.to_le_bytes());
        encoded_symbols.extend([symbol.class, 0]);
    }
    let len = u32::try_from(strings.len()).map_err(|_| "COFF string table too large")?;
    strings[..4].copy_from_slice(&len.to_le_bytes());
    let mut cursor = 20usize + sections.len() * 40;
    let symbol_offset = sections
        .iter()
        .try_fold(cursor, |offset, section| {
            offset
                .checked_add(section.data.len())?
                .checked_add(section.relocs.len() * 10)
        })
        .ok_or("COFF object too large")?;
    let mut out = Vec::new();
    out.extend(0x8664u16.to_le_bytes());
    out.extend((sections.len() as u16).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(
        u32::try_from(symbol_offset)
            .map_err(|_| "COFF object too large")?
            .to_le_bytes(),
    );
    out.extend((symbols.len() as u32).to_le_bytes());
    out.extend([0; 4]);
    for section in &sections {
        out.extend(section.name);
        out.extend([0; 8]);
        out.extend((section.data.len() as u32).to_le_bytes());
        out.extend((cursor as u32).to_le_bytes());
        cursor += section.data.len();
        out.extend(
            (if section.relocs.is_empty() {
                0
            } else {
                cursor as u32
            })
            .to_le_bytes(),
        );
        cursor += section.relocs.len() * 10;
        out.extend(0u32.to_le_bytes());
        out.extend((section.relocs.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(section.flags.to_le_bytes());
    }
    for section in sections {
        out.extend(section.data);
        for (offset, target) in section.relocs {
            out.extend(offset.to_le_bytes());
            out.extend(target.to_le_bytes());
            out.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
        }
    }
    out.extend(encoded_symbols);
    out.extend(strings);
    Ok(out)
}

pub(super) fn descriptors(library: &[u8], stem: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut descriptor = b"__IMPORT_DESCRIPTOR_".to_vec();
    descriptor.extend(stem);
    let mut thunk = vec![0x7f];
    thunk.extend(stem);
    thunk.extend(b"_NULL_THUNK_DATA");
    let mut dll_name = library.to_vec();
    dll_name.push(0);
    let first = object(
        vec![
            Section {
                name: b".idata$2",
                data: vec![0; 20],
                flags: 0xc0300040,
                relocs: vec![(12, 2), (0, 3), (16, 4)],
            },
            Section {
                name: b".idata$6",
                data: dll_name,
                flags: 0xc0200040,
                relocs: vec![],
            },
        ],
        vec![
            symbol(&descriptor, 1, 2),
            symbol(b".idata$2", 1, 104),
            symbol(b".idata$6", 2, 3),
            symbol(b".idata$4", 0, 104),
            symbol(b".idata$5", 0, 104),
            symbol(b"__NULL_IMPORT_DESCRIPTOR", 0, 2),
            symbol(&thunk, 0, 2),
        ],
    )?;
    let null = object(
        vec![Section {
            name: b".idata$3",
            data: vec![0; 20],
            flags: 0xc0300040,
            relocs: vec![],
        }],
        vec![symbol(b"__NULL_IMPORT_DESCRIPTOR", 1, 2)],
    )?;
    let last = object(
        vec![
            Section {
                name: b".idata$5",
                data: vec![0; 8],
                flags: 0xc0400040,
                relocs: vec![],
            },
            Section {
                name: b".idata$4",
                data: vec![0; 8],
                flags: 0xc0400040,
                relocs: vec![],
            },
        ],
        vec![symbol(&thunk, 1, 2)],
    )?;
    Ok(vec![
        (descriptor, first),
        (b"__NULL_IMPORT_DESCRIPTOR".to_vec(), null),
        (thunk, last),
    ])
}

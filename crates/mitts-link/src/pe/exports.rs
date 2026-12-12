/*
 * Mitts Link — PE export directory
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use super::{
    headers::put, headers::write_section, headers::OPTIONAL, image::align, image::FILE_ALIGN,
    image::INITIALIZED, image::READ, image::VIRTUAL_ALIGN, Result,
};
use crate::coff::Object;
use crate::pe::placement::Placement;

pub(super) fn make_relocatable(relocations: &mut Vec<u8>) {
    if relocations.is_empty() {
        // Even position-independent DLLs must be movable when their base is occupied.
        relocations.extend_from_slice(&[0, 0, 0, 0, 8, 0, 0, 0]);
    }
}

pub(super) fn mark_dll(bytes: &mut [u8]) {
    let flags = u16::from_le_bytes([bytes[0x96], bytes[0x97]]) | 0x2000;
    put(bytes, 0x96, flags.to_le_bytes());
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Export {
    pub name: Vec<u8>,
    pub symbol: Vec<u8>,
    pub data: bool,
}

impl Export {
    pub fn parse(text: &str) -> Result<Self> {
        let (spec, data) = match text.split_once(',') {
            Some((spec, attribute)) if attribute.eq_ignore_ascii_case("DATA") => (spec, true),
            Some(_) => return Err(format!("unsupported PE export {text}")),
            None => (text, false),
        };
        if spec.is_empty() {
            return Err(format!("unsupported PE export {text}"));
        }
        let (name, symbol) = spec.split_once('=').unwrap_or((spec, spec));
        if name.is_empty()
            || symbol.is_empty()
            || name.as_bytes().contains(&0)
            || symbol.as_bytes().contains(&0)
        {
            return Err(format!("invalid PE export {text}"));
        }
        Ok(Self {
            name: name.as_bytes().to_vec(),
            symbol: symbol.as_bytes().to_vec(),
            data,
        })
    }
}

pub(super) struct Table {
    pub size: u32,
    pub exports: Vec<Export>,
    library: Vec<u8>,
}

impl Table {
    pub fn place(&self, file: &mut u32, virtual_address: &mut u32) -> Result<Placement> {
        let place = Placement {
            rva: *virtual_address,
            file: *file as usize,
            size: self.size,
            raw_size: align(self.size, FILE_ALIGN)?,
            section: 0,
        };
        *file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        *virtual_address = align(
            virtual_address
                .checked_add(place.size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Ok(place)
    }

    pub fn emit(
        &self,
        bytes: &mut [u8],
        place: Placement,
        header: usize,
        objects: &[Object<'_>],
        placements: &[Vec<Option<Placement>>],
        definitions: &HashMap<&[u8], (usize, usize)>,
    ) -> Result<()> {
        write_section(bytes, header, b".edata", place, INITIALIZED | READ);
        put(bytes, OPTIONAL + 112, place.rva.to_le_bytes());
        put(bytes, OPTIONAL + 116, place.size.to_le_bytes());
        self.write(bytes, place, objects, placements, definitions)
    }

    pub fn new(library: Vec<u8>, mut exports: Vec<Export>) -> Result<Self> {
        exports.sort_by(|a, b| a.name.cmp(&b.name));
        if exports.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err("duplicate PE export name".into());
        }
        if exports.len() > u16::MAX as usize || library.contains(&0) {
            return Err("invalid PE export table".into());
        }
        let size = 40usize
            .checked_add(exports.len() * 10)
            .and_then(|n| n.checked_add(library.len() + 1))
            .and_then(|n| {
                exports
                    .iter()
                    .try_fold(n, |total, export| total.checked_add(export.name.len() + 1))
            })
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("PE export table is too large")?;
        Ok(Self {
            size,
            exports,
            library,
        })
    }

    pub fn write(
        &self,
        bytes: &mut [u8],
        place: Placement,
        objects: &[Object<'_>],
        placements: &[Vec<Option<Placement>>],
        definitions: &HashMap<&[u8], (usize, usize)>,
    ) -> Result<()> {
        let n = self.exports.len();
        let address = 40usize;
        let names = address + n * 4;
        let ordinals = names + n * 4;
        let mut string = ordinals + n * 2;
        let base = place.file;
        let rva = |offset: usize| place.rva + offset as u32;
        put(bytes, base + 12, rva(string).to_le_bytes());
        bytes[base + string..base + string + self.library.len()].copy_from_slice(&self.library);
        string += self.library.len() + 1;
        put(bytes, base + 16, 1u32.to_le_bytes());
        put(bytes, base + 20, (n as u32).to_le_bytes());
        put(bytes, base + 24, (n as u32).to_le_bytes());
        put(bytes, base + 28, rva(address).to_le_bytes());
        put(bytes, base + 32, rva(names).to_le_bytes());
        put(bytes, base + 36, rva(ordinals).to_le_bytes());
        for (index, export) in self.exports.iter().enumerate() {
            let &(oid, sid) = definitions.get(export.symbol.as_slice()).ok_or_else(|| {
                format!(
                    "missing PE export symbol {}",
                    String::from_utf8_lossy(&export.symbol)
                )
            })?;
            let symbol = objects[oid].symbols[sid]
                .as_ref()
                .ok_or("invalid PE export symbol")?;
            let section = placements[oid][(symbol.section - 1) as usize]
                .ok_or("PE export is not loadable")?;
            if symbol.value >= section.size {
                return Err("PE export lies outside its section".into());
            }
            put(
                bytes,
                base + address + index * 4,
                (section.rva + symbol.value).to_le_bytes(),
            );
            put(bytes, base + names + index * 4, rva(string).to_le_bytes());
            put(
                bytes,
                base + ordinals + index * 2,
                (index as u16).to_le_bytes(),
            );
            bytes[base + string..base + string + export.name.len()].copy_from_slice(&export.name);
            string += export.name.len() + 1;
        }
        Ok(())
    }
}

/*
 * Mitts Link — PE entry-point resolution
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use super::{
    image::{Placement, EXECUTE},
    Result,
};
use crate::coff::Object;

pub(super) fn resolve(
    entry: &[u8],
    definitions: &HashMap<&[u8], (usize, usize)>,
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
) -> Result<u32> {
    let (entry_object, entry_symbol) = definitions.get(entry).copied().ok_or_else(|| {
        format!(
            "missing COFF entry symbol {}",
            String::from_utf8_lossy(entry)
        )
    })?;
    let entry_symbol = objects[entry_object].symbols[entry_symbol]
        .as_ref()
        .unwrap();
    let entry_section = (entry_symbol.section - 1) as usize;
    let entry_place = placements[entry_object][entry_section].ok_or("entry is not loadable")?;
    if entry_symbol.value >= entry_place.size
        || objects[entry_object].sections[entry_section].characteristics & EXECUTE == 0
    {
        return Err("entry must refer to executable code".into());
    }
    entry_place
        .rva
        .checked_add(entry_symbol.value)
        .ok_or_else(|| "entry address overflows".into())
}

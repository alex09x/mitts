/*
 * Mitts Link — PE relocation section placement
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{
    image::{align, FILE_ALIGN, VIRTUAL_ALIGN},
    placement::Placement,
};
use crate::bytes::Result;

pub(super) fn needed(
    objects: &[crate::coff::Object<'_>],
    groups: &[super::segments::Group],
    has_tls: bool,
    dll: bool,
) -> bool {
    dll || has_tls
        || groups
            .iter()
            .flat_map(|group| &group.members)
            .any(|&(oid, sid)| {
                objects[oid].sections[sid]
                    .relocations
                    .iter()
                    .any(|relocation| relocation.kind == 1)
            })
}

pub(super) fn place(
    data: &[u8],
    file: &mut u32,
    virtual_address: &mut u32,
) -> Result<Option<Placement>> {
    if data.is_empty() {
        return Ok(None);
    }
    let size = u32::try_from(data.len()).map_err(|_| "PE relocation table overflows")?;
    let place = Placement {
        rva: *virtual_address,
        file: *file as usize,
        size,
        raw_size: align(size, FILE_ALIGN)?,
        section: 0,
    };
    *file = file
        .checked_add(place.raw_size)
        .ok_or("PE file size overflows")?;
    *virtual_address = align(
        virtual_address
            .checked_add(size)
            .ok_or("PE virtual address overflows")?,
        VIRTUAL_ALIGN,
    )?;
    Ok(Some(place))
}

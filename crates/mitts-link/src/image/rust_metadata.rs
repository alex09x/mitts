/*
 * Mitts Link — Non-loaded Rust metadata for shared objects
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{align, Placement, SectionHeaders};
use crate::bytes::{index, Result};
use crate::object::{Object, PROGBITS};

pub struct RustMetadata {
    offset: u64,
    size: u64,
    align: u64,
}

impl RustMetadata {
    pub(super) fn place(
        objects: &[Object<'_>],
        placements: &mut [Vec<Option<Placement>>],
        end: &mut u64,
    ) -> Result<Option<Self>> {
        let mut metadata = None;
        for (object, input) in objects.iter().enumerate() {
            for (section, data) in input.sections.iter().enumerate() {
                if !data.rust_metadata() {
                    continue;
                }
                if metadata.is_some() {
                    return Err("multiple Rust metadata sections in one shared library".into());
                }
                if !input.valid_rust_metadata(section) {
                    return Err("unsupported .rustc metadata section".into());
                }
                let offset = align(*end, data.align)?;
                *end = offset
                    .checked_add(data.size)
                    .ok_or("ELF file size overflow")?;
                placements[object][section] = Some(Placement {
                    address: 0,
                    offset: Some(index(offset)?),
                    size: data.size,
                });
                metadata = Some(Self {
                    offset,
                    size: data.size,
                    align: data.align,
                });
            }
        }
        Ok(metadata)
    }

    pub(super) fn add_section(&self, headers: &mut SectionHeaders) {
        headers.add(b".rustc", PROGBITS, 0, self.offset, self.size, self.align);
    }
}

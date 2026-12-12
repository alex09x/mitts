/*
 * Mitts Link — PE section placement
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub rva: u32,
    pub file: usize,
    pub size: u32,
    pub raw_size: u32,
    pub section: u16,
}

pub(super) fn align(value: u32, alignment: u32) -> crate::bytes::Result<u32> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| "PE alignment overflows".into())
}

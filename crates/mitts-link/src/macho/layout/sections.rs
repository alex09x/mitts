/*
 * Mitts Link — Mach-O output section grouping
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;

use crate::bytes::Result;

use super::super::commands::{align, PAGE};
use super::super::object::{label, padded};
use super::super::resolve::Target;
use super::{Group, Key, Layout};

impl Layout {
    pub fn address(&self, target: Target<'_>) -> Result<u64> {
        match target {
            Target::Section {
                object,
                section,
                offset,
                ..
            } => Ok(self.section(object, section, offset as usize)?.address),
            Target::Absolute(value) => Ok(value),
            Target::ImageBase => Ok(self.base),
            Target::Import { .. } => Err("Mach-O import requires an indirect reference".into()),
        }
    }
}

pub(super) fn segment_offsets(
    entries: &[(Key, Group)],
    file_end: usize,
    vm_end: u64,
) -> Result<(usize, u64)> {
    let alignment = entries
        .iter()
        .map(|(_, group)| 1usize << group.align)
        .max()
        .unwrap_or(PAGE)
        .max(PAGE);
    let mask = alignment as u64 - 1;
    let aligned_vm = vm_end.checked_add(mask).ok_or("Mach-O address overflow")? & !mask;
    Ok((align(file_end, alignment)?, aligned_vm))
}

impl Group {
    pub(super) fn new(key: Key, flags: u32) -> Self {
        Self {
            name: key.name,
            address: 0,
            file_offset: None,
            size: 0,
            align: 0,
            flags,
            segment: 0,
        }
    }

    pub(super) fn append(
        &mut self,
        size: usize,
        alignment: u32,
        bias: usize,
        flags: u32,
    ) -> Result<usize> {
        if self.flags as u8 != flags as u8 {
            return Err(format!(
                "conflicting Mach-O section kinds for {}",
                label(&self.name)
            ));
        }
        self.align = self.align.max(alignment);
        self.flags |= flags;
        let mask = (1usize << alignment) - 1;
        let padding = bias.wrapping_sub(self.size) & mask;
        let start = self
            .size
            .checked_add(padding)
            .ok_or("Mach-O section offset overflow")?;
        self.size = start
            .checked_add(size)
            .ok_or("Mach-O section size overflow")?;
        Ok(start)
    }

    pub(super) fn append_frames(
        &mut self,
        size: usize,
        alignment: u32,
        flags: u32,
    ) -> Result<usize> {
        if self.flags as u8 != flags as u8 {
            return Err("conflicting Mach-O EH frame section kinds".into());
        }
        // An inter-object hole of zero bytes looks like a terminator to
        // the unwinder. Align the output section without padding its records.
        self.align = self.align.max(alignment);
        self.flags |= flags;
        let start = self.size;
        self.size = self
            .size
            .checked_add(size)
            .ok_or("Mach-O EH frame size overflow")?;
        Ok(start)
    }
}

pub(super) fn region(name: &[u8; 16]) -> Option<u8> {
    [
        padded(b"__TEXT"),
        padded(b"__DATA_CONST"),
        padded(b"__DATA"),
    ]
    .iter()
    .position(|value| value == name)
    .map(|index| index as u8)
}

pub(super) fn synthetic(
    groups: &mut BTreeMap<Key, Group>,
    region: u8,
    name: &[u8],
    count: usize,
    width: usize,
    alignment: u32,
    flags: u32,
) -> Result<Option<Key>> {
    if count == 0 {
        return Ok(None);
    }
    let key = Key {
        region,
        order: 0,
        name: padded(name),
    };
    let mut group = Group::new(key, flags);
    group.append(
        count
            .checked_mul(width)
            .ok_or("Mach-O synthetic section overflow")?,
        alignment,
        0,
        flags,
    )?;
    if groups.insert(key, group).is_some() {
        return Err("input conflicts with a synthetic Mach-O section".into());
    }
    Ok(Some(key))
}

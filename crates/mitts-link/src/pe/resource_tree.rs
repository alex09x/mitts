/*
 * Mitts Link — PE resource tree reader and merger
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, u32_at, Result};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Key {
    Name(Vec<u16>),
    Id(u32),
}

pub(super) enum Entry {
    Directory(Directory),
    Data {
        rva: u32,
        size: u32,
        codepage: u32,
        reserved: u32,
    },
    Embedded {
        bytes: Vec<u8>,
        codepage: u32,
        reserved: u32,
    },
}

#[derive(Default)]
pub(super) struct Directory {
    pub metadata: [u8; 12],
    pub entries: BTreeMap<Key, Entry>,
}

impl Directory {
    pub(super) fn read(data: &[u8]) -> Result<Self> {
        let mut remaining = data.len().min(1_000_000);
        Self::read_at(data, 0, 0, &mut HashSet::new(), &mut remaining)
    }

    fn read_at(
        data: &[u8],
        at: usize,
        depth: usize,
        active: &mut HashSet<usize>,
        remaining: &mut usize,
    ) -> Result<Self> {
        if depth > 8 || !active.insert(at) {
            return Err("invalid PE resource directory nesting".into());
        }
        range(at, 16, data.len())?;
        let count = usize::from(u16_at(data, at + 12)?) + usize::from(u16_at(data, at + 14)?);
        range(
            at + 16,
            count
                .checked_mul(8)
                .ok_or("PE resource directory too large")?,
            data.len(),
        )?;
        let mut result = Self::default();
        result.metadata.copy_from_slice(&data[at..at + 12]);
        for index in 0..count {
            *remaining = remaining
                .checked_sub(1)
                .ok_or("PE resource tree exceeds expansion limit")?;
            let entry = at + 16 + index * 8;
            let name = u32_at(data, entry)?;
            let key = if name & 0x8000_0000 != 0 {
                let offset = (name & 0x7fff_ffff) as usize;
                let length = usize::from(u16_at(data, offset)?);
                let start = offset.checked_add(2).ok_or("PE resource name overflow")?;
                let bytes = range(
                    start,
                    length.checked_mul(2).ok_or("PE resource name overflow")?,
                    data.len(),
                )?;
                Key::Name(
                    data[bytes]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| u16::from_le_bytes(*b))
                        .collect(),
                )
            } else {
                Key::Id(name)
            };
            let target = u32_at(data, entry + 4)?;
            let offset = (target & 0x7fff_ffff) as usize;
            let value = if target & 0x8000_0000 != 0 {
                Entry::Directory(Self::read_at(data, offset, depth + 1, active, remaining)?)
            } else {
                range(offset, 16, data.len())?;
                Entry::Data {
                    rva: u32_at(data, offset)?,
                    size: u32_at(data, offset + 4)?,
                    codepage: u32_at(data, offset + 8)?,
                    reserved: u32_at(data, offset + 12)?,
                }
            };
            if result.entries.insert(key, value).is_some() {
                return Err("duplicate PE resource entry".into());
            }
        }
        active.remove(&at);
        Ok(result)
    }

    pub(super) fn merge(&mut self, other: Self) -> Result<()> {
        use std::collections::btree_map::Entry as MapEntry;
        if self.entries.is_empty() {
            self.metadata = other.metadata;
        }
        for (key, value) in other.entries {
            match self.entries.entry(key) {
                MapEntry::Vacant(slot) => {
                    slot.insert(value);
                }
                MapEntry::Occupied(mut slot) => match (slot.get_mut(), value) {
                    (Entry::Directory(existing), Entry::Directory(incoming)) => {
                        existing.merge(incoming)?
                    }
                    _ => return Err("duplicate PE resource entry".into()),
                },
            }
        }
        Ok(())
    }

    pub(super) fn add_manifest(&mut self, bytes: &[u8], dll: bool) -> Result<()> {
        self.add_resource(Key::Id(24), Key::Id(if dll { 2 } else { 1 }), 1033, bytes)
    }

    pub(super) fn add_resource(
        &mut self,
        kind: Key,
        name: Key,
        language_id: u16,
        bytes: &[u8],
    ) -> Result<()> {
        let mut language = Self::default();
        language.entries.insert(
            Key::Id(u32::from(language_id)),
            Entry::Embedded {
                bytes: bytes.to_vec(),
                codepage: 0,
                reserved: 0,
            },
        );
        let mut identifier = Self::default();
        identifier.entries.insert(name, Entry::Directory(language));
        let mut root = Self::default();
        root.entries.insert(kind, Entry::Directory(identifier));
        self.merge(root)
    }

    pub(super) fn materialize(&mut self, image: &[u8]) -> Result<()> {
        for entry in self.entries.values_mut() {
            match entry {
                Entry::Directory(child) => child.materialize(image)?,
                Entry::Data {
                    rva,
                    size,
                    codepage,
                    reserved,
                } => {
                    let bytes = super::resource_payload::read(image, *rva, *size)?;
                    *entry = Entry::Embedded {
                        bytes,
                        codepage: *codepage,
                        reserved: *reserved,
                    };
                }
                Entry::Embedded { .. } => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Directory;

    #[test]
    fn rejects_cycles_but_accepts_reused_directories() {
        let mut cyclic = vec![0u8; 24];
        cyclic[14..16].copy_from_slice(&1u16.to_le_bytes());
        cyclic[16..20].copy_from_slice(&1u32.to_le_bytes());
        cyclic[20..24].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        assert!(Directory::read(&cyclic).is_err());

        let mut reused = vec![0u8; 48];
        reused[14..16].copy_from_slice(&2u16.to_le_bytes());
        reused[16..20].copy_from_slice(&1u32.to_le_bytes());
        reused[20..24].copy_from_slice(&0x8000_0020u32.to_le_bytes());
        reused[24..28].copy_from_slice(&2u32.to_le_bytes());
        reused[28..32].copy_from_slice(&0x8000_0020u32.to_le_bytes());
        assert!(Directory::read(&reused).is_ok());
    }
}

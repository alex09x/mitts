/*
 * Mitts Build — Windows PE import and address tables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use crate::bytes::Result;

use super::archive::Import;

pub(super) struct Table<'a> {
    groups: Vec<Group<'a>>,
    pub data_size: u32,
    pub thunk_size: u32,
}

struct Group<'a> {
    library: &'a [u8],
    members: Vec<Import<'a>>,
}

impl<'a> Table<'a> {
    pub fn contains(&self, name: &[u8]) -> bool {
        self.groups
            .iter()
            .flat_map(|group| &group.members)
            .any(|import| {
                (import.code && import.symbol == name)
                    || name.strip_prefix(b"__imp_") == Some(import.symbol)
            })
    }

    pub fn new(imports: Vec<Import<'a>>) -> Result<Self> {
        let mut groups = Vec::<Group<'a>>::new();
        for import in imports {
            let index = groups
                .iter()
                .position(|group| group.library.eq_ignore_ascii_case(import.library));
            if let Some(index) = index {
                if !groups[index]
                    .members
                    .iter()
                    .any(|item| item.symbol == import.symbol)
                {
                    groups[index].members.push(import);
                }
            } else {
                groups.push(Group {
                    library: import.library,
                    members: vec![import],
                });
            }
        }
        if groups.is_empty() {
            return Ok(Self {
                groups,
                data_size: 0,
                thunk_size: 0,
            });
        }
        let mut size = (groups.len() + 1) * 20;
        let mut thunk_size = 0usize;
        for group in &groups {
            size += (group.members.len() + 1) * 16;
            size += group.library.len() + 1;
            for import in &group.members {
                if import.ordinal.is_none() {
                    size = (size + 1) & !1;
                    size += 2 + import.name.len() + 1;
                }
                thunk_size += usize::from(import.code) * 6;
            }
        }
        Ok(Self {
            groups,
            data_size: u32::try_from(size).map_err(|_| "PE import data overflows")?,
            thunk_size: u32::try_from(thunk_size).map_err(|_| "PE import stubs overflow")?,
        })
    }

    pub fn write(
        &self,
        image: &mut [u8],
        data_file: usize,
        data_rva: u32,
        thunk_file: usize,
        thunk_rva: u32,
    ) -> Result<HashMap<Vec<u8>, u32>> {
        let mut symbols = HashMap::new();
        let mut cursor = (self.groups.len() + 1) * 20;
        let mut stub = 0usize;
        for (group_index, group) in self.groups.iter().enumerate() {
            let lookup = cursor;
            let iat = lookup + (group.members.len() + 1) * 8;
            cursor = iat + (group.members.len() + 1) * 8;
            let library = cursor;
            let at = data_file + cursor;
            image[at..at + group.library.len()].copy_from_slice(group.library);
            cursor += group.library.len() + 1;
            let descriptor = data_file + group_index * 20;
            put(image, descriptor, add(data_rva, lookup)?.to_le_bytes());
            put(
                image,
                descriptor + 12,
                add(data_rva, library)?.to_le_bytes(),
            );
            put(image, descriptor + 16, add(data_rva, iat)?.to_le_bytes());
            for (index, import) in group.members.iter().enumerate() {
                let value = if let Some(ordinal) = import.ordinal {
                    (1u64 << 63) | u64::from(ordinal)
                } else {
                    cursor = (cursor + 1) & !1;
                    let name = cursor;
                    let at = data_file + cursor + 2;
                    image[at..at + import.name.len()].copy_from_slice(import.name);
                    cursor += 2 + import.name.len() + 1;
                    u64::from(add(data_rva, name)?)
                };
                put(image, data_file + lookup + index * 8, value.to_le_bytes());
                put(image, data_file + iat + index * 8, value.to_le_bytes());
                let address = add(data_rva, iat + index * 8)?;
                let mut indirect = b"__imp_".to_vec();
                indirect.extend_from_slice(import.symbol);
                if symbols.insert(indirect, address).is_some() {
                    return Err("duplicate COFF import symbol".into());
                }
                if import.code {
                    let stub_address = add(thunk_rva, stub)?;
                    let displacement = i64::from(address) - i64::from(stub_address) - 6;
                    let displacement = i32::try_from(displacement)
                        .map_err(|_| "PE import stub cannot reach its address table")?;
                    image[thunk_file + stub..thunk_file + stub + 2].copy_from_slice(&[0xff, 0x25]);
                    put(image, thunk_file + stub + 2, displacement.to_le_bytes());
                    if symbols
                        .insert(import.symbol.to_vec(), stub_address)
                        .is_some()
                    {
                        return Err("duplicate COFF import symbol".into());
                    }
                    stub += 6;
                }
            }
        }
        Ok(symbols)
    }
}

fn add(base: u32, offset: usize) -> Result<u32> {
    base.checked_add(u32::try_from(offset).map_err(|_| "PE import offset overflows")?)
        .ok_or_else(|| "PE import address overflows".into())
}

fn put<const N: usize>(image: &mut [u8], offset: usize, value: [u8; N]) {
    image[offset..offset + N].copy_from_slice(&value);
}

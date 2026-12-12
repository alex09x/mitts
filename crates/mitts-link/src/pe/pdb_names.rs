/*
 * Mitts Link — PDB global string table
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::collections::HashMap;

pub(super) fn build(names: &[&[u8]]) -> Result<(Vec<u8>, Vec<u32>)> {
    let mut strings = vec![0, 0]; // offset zero is reserved; offset one is the empty string
    let mut indices = HashMap::<Vec<u8>, u32>::new();
    indices.insert(Vec::new(), 1);
    let mut entries = vec![(Vec::new(), 1u32)];
    let mut offsets = Vec::with_capacity(names.len());
    for &name in names {
        if name.contains(&0) {
            return Err("PDB string contains a NUL byte".into());
        }
        let offset = if let Some(&offset) = indices.get(name) {
            offset
        } else {
            let offset =
                u32::try_from(strings.len()).map_err(|_| "PDB string table is too large")?;
            strings.extend(name);
            strings.push(0);
            indices.insert(name.to_vec(), offset);
            entries.push((name.to_vec(), offset));
            offset
        };
        offsets.push(offset);
    }
    let count = u32::try_from(entries.len()).map_err(|_| "too many PDB strings")?;
    let capacity = entries
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(1))
        .ok_or("PDB string table is too large")?;
    let capacity_u32 = u32::try_from(capacity).map_err(|_| "PDB string table is too large")?;
    let mut buckets = vec![0u32; capacity];
    for (name, offset) in entries {
        let mut slot = super::pdb_info::hash(&name) as usize % capacity;
        while buckets[slot] != 0 {
            slot = (slot + 1) % capacity;
        }
        buckets[slot] = offset;
    }
    let size = u32::try_from(strings.len()).map_err(|_| "PDB string table is too large")?;
    let mut out = Vec::new();
    out.extend(0xeffeeffeu32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(strings);
    out.extend(capacity_u32.to_le_bytes());
    for bucket in buckets {
        out.extend(bucket.to_le_bytes());
    }
    out.extend(count.to_le_bytes());
    Ok((out, offsets))
}

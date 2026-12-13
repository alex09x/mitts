/*
 * Mitts Link — PE resource tree serialization
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::resource_tree::{Directory, Entry, Key};
use crate::bytes::Result;

pub(super) fn write(root: &Directory, rva: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    directory(&mut out, root, rva)?;
    Ok(out)
}

fn offset(out: &[u8]) -> Result<u32> {
    let value = u32::try_from(out.len()).map_err(|_| "PE resource tree too large")?;
    if value >= 0x8000_0000 {
        return Err("PE resource tree too large".into());
    }
    Ok(value)
}

fn align(out: &mut Vec<u8>, n: usize) {
    while !out.len().is_multiple_of(n) {
        out.push(0);
    }
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn directory(out: &mut Vec<u8>, dir: &Directory, rva: u32) -> Result<u32> {
    align(out, 4);
    let start = offset(out)?;
    let count = dir.entries.len();
    let names = dir
        .entries
        .keys()
        .filter(|key| matches!(key, Key::Name(_)))
        .count();
    let ids = count - names;
    let named = u16::try_from(names).map_err(|_| "too many named PE resources")?;
    let numeric = u16::try_from(ids).map_err(|_| "too many numbered PE resources")?;
    let bytes = count
        .checked_mul(8)
        .and_then(|n| n.checked_add(16))
        .ok_or("PE resource directory too large")?;
    out.resize(
        out.len()
            .checked_add(bytes)
            .ok_or("PE resource directory too large")?,
        0,
    );
    let at = start as usize;
    out[at..at + 12].copy_from_slice(&dir.metadata);
    out[at + 12..at + 14].copy_from_slice(&named.to_le_bytes());
    out[at + 14..at + 16].copy_from_slice(&numeric.to_le_bytes());
    for (index, (key, entry)) in dir.entries.iter().enumerate() {
        let slot = at + 16 + index * 8;
        let name = match key {
            Key::Id(value) => *value,
            Key::Name(text) => {
                align(out, 2);
                let value = offset(out)? | 0x8000_0000;
                let length = u16::try_from(text.len()).map_err(|_| "PE resource name too long")?;
                out.extend_from_slice(&length.to_le_bytes());
                for ch in text {
                    out.extend_from_slice(&ch.to_le_bytes());
                }
                value
            }
        };
        put_u32(out, slot, name);
        let target = match entry {
            Entry::Directory(child) => directory(out, child, rva)? | 0x8000_0000,
            Entry::Data {
                rva,
                size,
                codepage,
                reserved,
            } => {
                align(out, 4);
                let value = offset(out)?;
                out.extend_from_slice(&rva.to_le_bytes());
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&codepage.to_le_bytes());
                out.extend_from_slice(&reserved.to_le_bytes());
                value
            }
            Entry::Embedded(bytes) => {
                align(out, 4);
                let value = offset(out)?;
                out.resize(
                    out.len()
                        .checked_add(16)
                        .ok_or("PE resource tree too large")?,
                    0,
                );
                let payload = offset(out)?;
                let data_rva = rva.checked_add(payload).ok_or("PE resource RVA overflow")?;
                put_u32(out, value as usize, data_rva);
                put_u32(
                    out,
                    value as usize + 4,
                    u32::try_from(bytes.len()).map_err(|_| "PE resource too large")?,
                );
                out.extend_from_slice(bytes);
                value
            }
        };
        put_u32(out, slot + 4, target);
    }
    Ok(start)
}

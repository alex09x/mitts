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

struct Pending<'a> {
    slot: usize,
    key: &'a Key,
    entry: &'a Entry,
}

pub(super) fn write(root: &Directory, rva: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut entries = Vec::new();
    directory(&mut out, root, &mut entries)?;
    for pending in &entries {
        let name = match pending.key {
            Key::Id(value) => *value,
            Key::Name(text) => {
                align(&mut out, 2)?;
                let value = offset(&out)? | 0x8000_0000;
                let length = u16::try_from(text.len()).map_err(|_| "PE resource name too long")?;
                append(&mut out, &length.to_le_bytes())?;
                for ch in text {
                    append(&mut out, &ch.to_le_bytes())?;
                }
                value
            }
        };
        put_u32(&mut out, pending.slot, name);
    }
    let mut payloads = Vec::new();
    for pending in entries {
        match pending.entry {
            Entry::Directory(_) => {}
            Entry::Data { .. } => return Err("PE resource data was not materialized".into()),
            Entry::Embedded {
                bytes,
                codepage,
                reserved,
            } => {
                align(&mut out, 4)?;
                let at = offset(&out)?;
                append(&mut out, &[0; 16])?;
                put_u32(&mut out, pending.slot + 4, at);
                put_u32(
                    &mut out,
                    at as usize + 4,
                    u32::try_from(bytes.len()).map_err(|_| "PE resource too large")?,
                );
                put_u32(&mut out, at as usize + 8, *codepage);
                put_u32(&mut out, at as usize + 12, *reserved);
                payloads.push((at as usize, bytes));
            }
        }
    }
    for (at, bytes) in payloads {
        align(&mut out, 4)?;
        let data_rva = rva
            .checked_add(offset(&out)?)
            .ok_or("PE resource RVA overflow")?;
        put_u32(&mut out, at, data_rva);
        append(&mut out, bytes)?;
    }
    Ok(out)
}

fn offset(out: &[u8]) -> Result<u32> {
    u32::try_from(out.len()).map_err(|_| "PE resource tree too large".into())
}

fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let end = out
        .len()
        .checked_add(bytes.len())
        .ok_or("PE resource tree too large")?;
    if end > 512 * 1024 * 1024 {
        return Err("PE resource tree too large".into());
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn align(out: &mut Vec<u8>, n: usize) -> Result<()> {
    while !out.len().is_multiple_of(n) {
        append(out, &[0])?;
    }
    Ok(())
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn directory<'a>(
    out: &mut Vec<u8>,
    dir: &'a Directory,
    entries: &mut Vec<Pending<'a>>,
) -> Result<u32> {
    align(out, 4)?;
    let start = offset(out)?;
    let count = dir.entries.len();
    let names = dir
        .entries
        .keys()
        .filter(|key| matches!(key, Key::Name(_)))
        .count();
    let named = u16::try_from(names).map_err(|_| "too many named PE resources")?;
    let numeric = u16::try_from(count - names).map_err(|_| "too many numbered PE resources")?;
    let size = count
        .checked_mul(8)
        .and_then(|n| n.checked_add(16))
        .ok_or("PE resource directory too large")?;
    let end = out
        .len()
        .checked_add(size)
        .ok_or("PE resource directory too large")?;
    if end > 512 * 1024 * 1024 {
        return Err("PE resource tree too large".into());
    }
    out.resize(end, 0);
    let at = start as usize;
    out[at..at + 12].copy_from_slice(&dir.metadata);
    out[at + 12..at + 14].copy_from_slice(&named.to_le_bytes());
    out[at + 14..at + 16].copy_from_slice(&numeric.to_le_bytes());
    for (index, (key, entry)) in dir.entries.iter().enumerate() {
        let slot = at + 16 + index * 8;
        entries.push(Pending { slot, key, entry });
        if let Entry::Directory(child) = entry {
            let target = directory(out, child, entries)? | 0x8000_0000;
            put_u32(out, slot + 4, target);
        }
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::{write, Directory, Key};
    use crate::bytes::{u16_at, u32_at};

    #[test]
    fn names_and_data_follow_all_directory_tables() {
        fn visit(
            data: &[u8],
            at: usize,
            dirs: &mut Vec<usize>,
            names: &mut Vec<(usize, usize)>,
            leaves: &mut Vec<usize>,
        ) {
            let count = usize::from(u16_at(data, at + 12).unwrap())
                + usize::from(u16_at(data, at + 14).unwrap());
            dirs.push(at + 16 + count * 8);
            for index in 0..count {
                let entry = at + 16 + index * 8;
                let name = u32_at(data, entry).unwrap();
                if name & 0x8000_0000 != 0 {
                    let start = (name & 0x7fff_ffff) as usize;
                    names.push((
                        start,
                        start + 2 + usize::from(u16_at(data, start).unwrap()) * 2,
                    ));
                }
                let target = u32_at(data, entry + 4).unwrap();
                if target & 0x8000_0000 != 0 {
                    visit(data, (target & 0x7fff_ffff) as usize, dirs, names, leaves);
                } else {
                    leaves.push(target as usize);
                }
            }
        }
        let mut tree = Directory::default();
        tree.add_resource(
            Key::Id(10),
            Key::Name("named".encode_utf16().collect()),
            1033,
            b"one",
        )
        .unwrap();
        tree.add_resource(Key::Id(24), Key::Id(1), 1033, b"two")
            .unwrap();
        let bytes = write(&tree, 0x2000).unwrap();
        let mut dirs = Vec::new();
        let mut names = Vec::new();
        let mut leaves = Vec::new();
        visit(&bytes, 0, &mut dirs, &mut names, &mut leaves);
        assert!(!names.is_empty() && !leaves.is_empty());
        assert!(names
            .iter()
            .all(|(start, _)| *start >= *dirs.iter().max().unwrap()));
        assert!(leaves
            .iter()
            .all(|start| *start >= *names.iter().map(|(_, end)| end).max().unwrap()));
    }
}

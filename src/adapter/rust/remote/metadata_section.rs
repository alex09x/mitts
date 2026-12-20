// Mitts Build — the crate metadata section of a compiled proc macro
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! rustc stores a dynamic library's crate metadata in a section named `.rustc` (in the
//! `__DATA` segment on Apple targets). Only the headers and that section are read: a proc
//! macro is often tens of megabytes, and a warm build asks for every one of them.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Largest section or header table read; a proc macro's metadata is far smaller.
const LIMIT: u64 = 256 * 1024 * 1024;

/// The `.rustc` section of a 64-bit little-endian ELF, PE or Mach-O file, if it has one.
pub(super) fn rustc_section(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 64];
    file.read_exact(&mut head).ok()?;
    let (offset, size) = match head {
        [0x7f, b'E', b'L', b'F', 2, 1, ..] => elf(&mut file, &head)?,
        [0xcf, 0xfa, 0xed, 0xfe, ..] => mach_o(&mut file, &head)?,
        [b'M', b'Z', ..] => pe(&mut file, &head)?,
        _ => return None,
    };
    read_at(&mut file, offset, size)
}

fn elf(file: &mut File, head: &[u8]) -> Option<(u64, u64)> {
    let (table_at, entry, count, names) = (
        le::<8>(head, 0x28)?,
        le::<2>(head, 0x3a)?,
        le::<2>(head, 0x3c)?,
        le::<2>(head, 0x3e)?,
    );
    if entry != 64 || names >= count {
        return None;
    }
    let table = read_at(file, table_at, count * 64)?;
    let section = |i: u64| -> Option<(u64, u64, u64)> {
        let at = i as usize * 64;
        Some((
            le::<4>(&table, at)?,
            le::<8>(&table, at + 0x18)?,
            le::<8>(&table, at + 0x20)?,
        ))
    };
    let (_, offset, size) = section(names)?;
    let strings = read_at(file, offset, size)?;
    (0..count)
        .filter_map(section)
        .find_map(|(name, offset, size)| {
            let name = strings.get(name as usize..)?;
            name.starts_with(b".rustc\0").then_some((offset, size))
        })
}

fn pe(file: &mut File, head: &[u8]) -> Option<(u64, u64)> {
    let signature = le::<4>(head, 0x3c)?;
    let coff = read_at(file, signature, 24)?;
    if coff[..4] != *b"PE\0\0" {
        return None;
    }
    let (count, optional) = (le::<2>(&coff, 6)?, le::<2>(&coff, 20)?);
    let table = read_at(file, signature + 24 + optional, count * 40)?;
    table.as_chunks::<40>().0.iter().find_map(|s| {
        if s[..8] != *b".rustc\0\0" {
            return None;
        }
        let (virtual_size, raw_size) = (le::<4>(s, 8)?, le::<4>(s, 16)?);
        let size = match virtual_size {
            0 => raw_size,
            v => v.min(raw_size),
        };
        Some((le::<4>(s, 20)?, size))
    })
}

fn mach_o(file: &mut File, head: &[u8]) -> Option<(u64, u64)> {
    const SEGMENT_64: u64 = 0x19;
    let (count, size) = (le::<4>(head, 16)?, le::<4>(head, 20)?);
    let commands = read_at(file, 32, size)?;
    let mut at = 0usize;
    for _ in 0..count {
        let (command, length) = (
            le::<4>(&commands, at)?,
            le::<4>(&commands, at + 4)? as usize,
        );
        if command == SEGMENT_64 {
            for i in 0..le::<4>(&commands, at + 64)? as usize {
                let s = commands.get(at + 72 + i * 80..at + 72 + (i + 1) * 80)?;
                if s.starts_with(b".rustc\0") {
                    return Some((le::<4>(s, 48)?, le::<8>(s, 40)?));
                }
            }
        }
        if length == 0 {
            return None;
        }
        at += length;
    }
    None
}

fn read_at(file: &mut File, offset: u64, size: u64) -> Option<Vec<u8>> {
    if size > LIMIT {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut data).ok()?;
    Some(data)
}

/// The little-endian integer of `N` bytes at `at`.
fn le<const N: usize>(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(N)?)?;
    Some(bytes.iter().rev().fold(0, |n, &b| n << 8 | b as u64))
}

#[cfg(test)]
mod tests {
    use super::rustc_section;

    const METADATA: &[u8] = b"rust\0\0\0\x0aSVH and the rest";

    fn put(data: &mut Vec<u8>, at: usize, bytes: &[u8]) {
        if data.len() < at + bytes.len() {
            data.resize(at + bytes.len(), 0);
        }
        data[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn elf() -> Vec<u8> {
        let strings = b"\0.shstrtab\0.rustc\0";
        let (strings_at, metadata_at, table_at) = (64, 64 + strings.len(), 128);
        let mut f = b"\x7fELF\x02\x01".to_vec();
        put(&mut f, 0x28, &(table_at as u64).to_le_bytes());
        for (at, v) in [(0x3a, 64u16), (0x3c, 3), (0x3e, 1)] {
            put(&mut f, at, &v.to_le_bytes());
        }
        put(&mut f, strings_at, strings);
        put(&mut f, metadata_at, METADATA);
        for (i, name, at, size) in [
            (1, 1u32, strings_at, strings.len()),
            (2, 11, metadata_at, METADATA.len()),
        ] {
            let entry = table_at + i * 64;
            put(&mut f, entry, &name.to_le_bytes());
            put(&mut f, entry + 0x18, &(at as u64).to_le_bytes());
            put(&mut f, entry + 0x20, &(size as u64).to_le_bytes());
        }
        put(&mut f, table_at + 3 * 64 - 1, &[0]);
        f
    }

    fn pe() -> Vec<u8> {
        let mut f = b"MZ".to_vec();
        put(&mut f, 0x3c, &64u32.to_le_bytes());
        put(&mut f, 64, b"PE\0\0");
        put(&mut f, 64 + 6, &1u16.to_le_bytes());
        put(&mut f, 64 + 24, b".rustc\0\0");
        put(&mut f, 64 + 24 + 8, &(METADATA.len() as u32).to_le_bytes());
        put(&mut f, 64 + 24 + 16, &512u32.to_le_bytes());
        put(&mut f, 64 + 24 + 20, &512u32.to_le_bytes());
        put(&mut f, 512, METADATA);
        put(&mut f, 1023, &[0]);
        f
    }

    fn mach_o() -> Vec<u8> {
        let mut f = vec![0xcf, 0xfa, 0xed, 0xfe];
        put(&mut f, 16, &1u32.to_le_bytes());
        put(&mut f, 20, &(72u32 + 80).to_le_bytes());
        put(&mut f, 32, &0x19u32.to_le_bytes());
        put(&mut f, 36, &(72u32 + 80).to_le_bytes());
        put(&mut f, 32 + 64, &1u32.to_le_bytes());
        put(&mut f, 32 + 72, b".rustc\0");
        put(&mut f, 32 + 72 + 16, b"__DATA\0");
        put(&mut f, 32 + 72 + 40, &(METADATA.len() as u64).to_le_bytes());
        put(&mut f, 32 + 72 + 48, &256u32.to_le_bytes());
        put(&mut f, 256, METADATA);
        f
    }

    #[test]
    fn the_metadata_section_is_found_in_elf_pe_and_mach_o() {
        let dir = tempfile::tempdir().unwrap();
        for (name, data) in [("elf", elf()), ("pe", pe()), ("mach-o", mach_o())] {
            let path = dir.path().join(name);
            std::fs::write(&path, &data).unwrap();
            assert_eq!(rustc_section(&path).as_deref(), Some(METADATA), "{name}");
            // Without the section, or cut short, there is nothing to bind.
            let mut renamed = data.clone();
            let at = renamed.windows(6).position(|w| w == b".rustc").unwrap();
            renamed[at..at + 6].copy_from_slice(b".other");
            std::fs::write(&path, &renamed).unwrap();
            assert_eq!(rustc_section(&path), None, "{name} renamed");
            std::fs::write(&path, &data[..40]).unwrap();
            assert_eq!(rustc_section(&path), None, "{name} truncated");
        }
        // A test binary has no `.rustc` section.
        assert_eq!(rustc_section(&std::env::current_exe().unwrap()), None);
    }
}

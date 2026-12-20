// Mitts Build — what the dependents of a proc macro are keyed by
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{dag_cache::ExecutionContext, types::PlannedCompilationUnit};
use super::portable_dwarf;
use crate::core::{action_cache::CachedOutput, hash::Sha256};
use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Largest `.rustc` section read; a proc macro's metadata is far smaller.
const METADATA_LIMIT: u64 = 256 * 1024 * 1024;

/// The hash a dependent binds for one output of `unit` (see `bind_interface_digest`).
///
/// A proc macro has no `.rmeta`, so its dependents bind its bytes. With unpacked DWARF those
/// name this cache's `.dwo` directory (its own objects and those of the host libraries it
/// links), and the linker orders its strings by them, so no other cache has the same bytes.
/// While S3 is on, a proc macro of an immutable package binds its `.rustc` section instead:
/// the crate metadata with the SVH that rustc checks in dependents, like a library's `.rmeta`.
pub(in crate::adapter::rust) fn bound_hash<'a>(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    out: &'a CachedOutput,
) -> Cow<'a, str> {
    if unit.kind != "proc-macro" || !portable_dwarf(unit) {
        return Cow::Borrowed(&out.cas_hash);
    }
    match rustc_section(&ctx.cas.object_path(&out.cas_hash)) {
        Some(metadata) => Cow::Owned(format!("rustc:{}", Sha256::digest(&metadata))),
        None => Cow::Borrowed(&out.cas_hash),
    }
}

/// The `.rustc` section of a 64-bit little-endian ELF file, if it has one.
fn rustc_section(path: &Path) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return None;
    }
    let shoff = u64_at(&header, 0x28);
    let (entsize, count, names) = (
        u16_at(&header, 0x3a),
        u16_at(&header, 0x3c),
        u16_at(&header, 0x3e),
    );
    if entsize != 64 || count == 0 || names >= count {
        return None;
    }
    let mut table = vec![0u8; count as usize * 64];
    file.seek(SeekFrom::Start(shoff)).ok()?;
    file.read_exact(&mut table).ok()?;
    let section = |i: u64| {
        let at = i as usize * 64;
        (
            u32_at(&table, at) as usize,
            u64_at(&table, at + 0x18),
            u64_at(&table, at + 0x20),
        )
    };
    let read = |file: &mut std::fs::File, offset: u64, size: u64| -> Option<Vec<u8>> {
        if size > METADATA_LIMIT {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut data).ok()?;
        Some(data)
    };
    let (_, offset, size) = section(names);
    let strings = read(&mut file, offset, size)?;
    let (_, offset, size) = (0..count).map(section).find(|&(name, _, _)| {
        strings
            .get(name..)
            .is_some_and(|s| s.starts_with(b".rustc\0"))
    })?;
    read(&mut file, offset, size)
}

fn u16_at(data: &[u8], at: usize) -> u64 {
    u16::from_le_bytes([data[at], data[at + 1]]) as u64
}

fn u32_at(data: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as u64
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_proc_macro_is_bound_by_its_metadata_section() {
        let exe = std::env::current_exe().unwrap();
        if std::fs::read(&exe).unwrap()[..4] != *b"\x7fELF" {
            return;
        }
        // A test binary has no `.rustc` section; a missing name is not found elsewhere.
        assert_eq!(super::rustc_section(&exe), None);
        let dir = tempfile::tempdir().unwrap();
        let not_elf = dir.path().join("x.so");
        std::fs::write(&not_elf, b"\x7fELF but too short").unwrap();
        assert_eq!(super::rustc_section(&not_elf), None);
    }
}

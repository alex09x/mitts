// Mitts Build — versioned memory-mapped CMake records.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::core::hash::Sha256;
use anyhow::{ensure, Result};
use bincode::Options;
use memmap2::Mmap;
use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

// Eight-byte type/version, little-endian metadata length, SHA-256, then
// bincode metadata and an optional array of little-endian dependency IDs.
// Bump the corresponding magic whenever a field layout changes.
pub(super) const STATE: &[u8; 8] = b"MITSDEP1";
pub(super) const PLAN: &[u8; 8] = b"MITSPLN1";
pub(super) const NOOP: &[u8; 8] = b"MITSNOP1";
pub(super) const SYSTEM: &[u8; 8] = b"MITSSYS1";
const HEADER: usize = 48;
const LIMIT: u64 = 512 << 20;

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_little_endian()
        .with_varint_encoding()
        .reject_trailing_bytes()
}

fn digest(header: &[u8], data: &[u8]) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(header);
    sha.update(data);
    sha.finalize()
}

pub(super) fn read<T: DeserializeOwned>(path: &Path, kind: &[u8; 8], limit: u64) -> Option<T> {
    let (value, map, start) = mapped(path, kind, limit)?;
    (map.len() == start).then_some(value)
}

pub(super) fn mapped<T: DeserializeOwned>(
    path: &Path,
    kind: &[u8; 8],
    limit: u64,
) -> Option<(T, Mmap, usize)> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !(HEADER as u64..=limit.min(LIMIT)).contains(&meta.len()) {
        return None;
    }
    // SAFETY: Mitts owns these files. Every writer creates a new inode and
    // renames it into place. No writer truncates or edits a mapped inode.
    // Readers keep the old mapping alive across replacement.
    let map = unsafe { Mmap::map(&file) }.ok()?;
    let header = map.get(..HEADER)?;
    if &header[..8] != kind || digest(&header[..16], &map[HEADER..]) != header[16..] {
        return None;
    }
    let len = u64::from_le_bytes(header[8..16].try_into().ok()?);
    let end = HEADER.checked_add(usize::try_from(len).ok()?)?;
    let data = map.get(HEADER..end)?;
    let value = codec().with_limit(len).deserialize(data).ok()?;
    Some((value, map, end))
}

pub(super) fn write(
    path: &Path,
    kind: &[u8; 8],
    limit: u64,
    value: &impl Serialize,
    ids: &[u8],
) -> Result<()> {
    let mut data = Vec::new();
    codec().serialize_into(&mut data, value)?;
    let mut header = [0; HEADER];
    header[..8].copy_from_slice(kind);
    header[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
    let size = (HEADER + data.len() + ids.len()) as u64;
    ensure!(
        size <= limit.min(LIMIT),
        "CMake snapshot exceeds size limit"
    );
    let mut sha = Sha256::new();
    sha.update(&header[..16]);
    sha.update(&data);
    sha.update(ids);
    header[16..].copy_from_slice(&sha.finalize());

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{id}.tmp", std::process::id()));
    let mut f = File::create_new(&tmp)?;
    let result = f
        .write_all(&header)
        .and_then(|_| f.write_all(&data))
        .and_then(|_| f.write_all(ids));
    drop(f);
    if let Err(error) = result.and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_wrong_kind_truncation_corruption_and_unexpected_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("test.bin");
        let load = || read::<u32>(&path, NOOP, 1024);
        write(&path, NOOP, 1024, &42u32, &[]).unwrap();
        assert_eq!(load(), Some(42));
        assert!(read::<u32>(&path, PLAN, 1024).is_none());
        assert!(read::<u32>(&path, NOOP, 16).is_none());
        let mut bytes = fs::read(&path).unwrap();
        for n in [0, HEADER - 1, HEADER] {
            fs::write(&path, &bytes[..n]).unwrap();
            assert!(load().is_none());
        }
        bytes[HEADER] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(load().is_none());
        write(&path, NOOP, 1024, &42u32, &[1]).unwrap();
        assert!(load().is_none());
    }
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2027 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The launcher ends in the absolute UTF-16 path, its byte length and a format tag.
//! Both the executable and its configuration are published in one rename.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

pub(super) const TAG: &[u8] = b"mitts-cargo-shim-v1\0";

fn open(path: &Path) -> io::Result<(File, u32)> {
    let mut file = File::open(path)?;
    let mut trailer = [0; 4 + TAG.len()];
    file.seek(SeekFrom::End(-(trailer.len() as i64)))?;
    file.read_exact(&mut trailer)?;
    let size = u32::from_le_bytes(trailer[..4].try_into().unwrap());
    if &trailer[4..] != TAG || size == 0 || size > 65534 || !size.is_multiple_of(2) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Mitts launcher",
        ));
    }
    file.seek(SeekFrom::End(-i64::from(size) - trailer.len() as i64))?;
    Ok((file, size))
}

pub(super) fn is_launcher(path: &Path) -> bool {
    open(path).is_ok()
}

pub(super) fn target(path: &Path) -> io::Result<PathBuf> {
    let (mut file, size) = open(path)?;
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let target = PathBuf::from(OsString::from_wide(&wide));
    if !target.is_absolute() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Mitts path",
        ));
    }
    Ok(target)
}

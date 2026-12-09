/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

pub type Result<T> = std::result::Result<T, String>;

pub fn index(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| "file offset is outside the host address space".into())
}

pub fn range(offset: usize, size: usize, len: usize) -> Result<Range<usize>> {
    offset
        .checked_add(size)
        .filter(|&end| end <= len)
        .map(|end| offset..end)
        .ok_or_else(|| "truncated ELF data or out-of-range offset".into())
}

pub fn read<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    bytes.copy_from_slice(&data[range(offset, N, data.len())?]);
    Ok(bytes)
}

pub fn string(table: &[u8], offset: u32) -> Result<&[u8]> {
    let rest = table
        .get(offset as usize..)
        .ok_or("string table offset out of range")?;
    let end = find_nul(rest).ok_or("unterminated string")?;
    Ok(&rest[..end])
}

#[cfg(target_os = "linux")]
fn find_nul(bytes: &[u8]) -> Option<usize> {
    if *bytes.first()? == 0 {
        return Some(0);
    }
    // The complete byte range passed to memchr is readable for this call.
    let end = unsafe { libc::memchr(bytes.as_ptr().cast(), 0, bytes.len()) };
    if end.is_null() {
        return None;
    }
    // A non-null result points to the first matching byte in that same range.
    Some(unsafe { end.cast::<u8>().offset_from_unsigned(bytes.as_ptr()) })
}

#[cfg(not(target_os = "linux"))]
fn find_nul(bytes: &[u8]) -> Option<usize> {
    std::ffi::CStr::from_bytes_until_nul(bytes)
        .ok()
        .map(|name| name.to_bytes().len())
}

pub fn u16_at(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(read(data, offset)?))
}

pub fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(read(data, offset)?))
}

pub fn u64_at(data: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(read(data, offset)?))
}

#[cfg(test)]
mod tests {
    use super::string;

    #[test]
    fn reads_raw_string_table_names_only_through_their_first_nul() {
        let names = b"\0pre\xfffix\0next\0unterminated";
        assert_eq!(string(names, 0).unwrap(), b"");
        assert_eq!(string(names, 1).unwrap(), b"pre\xfffix");
        assert_eq!(string(names, 5).unwrap(), b"fix");
        assert_eq!(string(names, 9).unwrap(), b"next");
        assert!(string(names, 14).is_err());
        assert!(string(names, names.len() as u32).is_err());
        assert!(string(names, u32::MAX).is_err());
    }
}

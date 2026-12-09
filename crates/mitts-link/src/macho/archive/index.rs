/*
 * Mitts Link — Symbol index records in BSD and GNU archives
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use crate::bytes::{index, range, read, u32_at, u64_at, Result};

use super::Source;

type Symbols<'a> = Vec<(&'a [u8], usize)>;
type OwnedSymbols = Vec<(Vec<u8>, usize)>;

pub(super) fn read_bsd(source: &Source, data: Range<usize>, wide: bool) -> Result<OwnedSymbols> {
    let word = if wide { 8 } else { 4 };
    let mut field = [0; 8];
    let field = &mut field[..word];
    range(0, word, data.len())?;
    source.read_into(data.start, field)?;
    let records = bsd_number(field, 0, wide)?;
    if !records.is_multiple_of(2 * word) {
        return Err("invalid BSD archive symbol table length".into());
    }
    let entries = range(word, records, data.len())?;
    let size = range(entries.end, word, data.len())?;
    source.read_into(data.start + size.start, field)?;
    let names = range(size.end, bsd_number(field, 0, wide)?, data.len())?;
    if records == 0 {
        return Ok(Vec::new());
    }
    let bytes = source.read(data.start, names.end)?;
    Ok(owned(bsd(&bytes, wide)?))
}

pub(super) fn read_gnu(source: &Source, data: Range<usize>, wide: bool) -> Result<OwnedSymbols> {
    let word = if wide { 8 } else { 4 };
    let mut field = [0; 8];
    let field = &mut field[..word];
    range(0, word, data.len())?;
    source.read_into(data.start, field)?;
    let count = gnu_number(field, 0, wide)?;
    let size = count
        .checked_mul(word)
        .ok_or("GNU archive symbol table size overflows")?;
    let entries = range(word, size, data.len())?;
    range(entries.end, count, data.len())?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = source.read(data.start, entries.end)?.into_owned();
    let mut remaining = count;
    let mut chunk = [0; 8192];
    for at in ((data.start + entries.end)..data.end).step_by(chunk.len()) {
        let part = &mut chunk[..8192.min(data.end - at)];
        source.read_into(at, part)?;
        let end = part.iter().position(|&byte| {
            remaining -= usize::from(byte == 0);
            remaining == 0
        });
        let part = &part[..end.map_or(part.len(), |at| at + 1)];
        bytes
            .try_reserve(part.len())
            .map_err(|error| format!("GNU index allocation failed: {error}"))?;
        bytes.extend_from_slice(part);
        if end.is_some() {
            return Ok(owned(gnu(&bytes, wide)?));
        }
    }
    Err("unterminated archive symbol name".into())
}

fn bsd(data: &[u8], wide: bool) -> Result<Symbols<'_>> {
    let word = if wide { 8 } else { 4 };
    let number = |bytes: &[u8], at| bsd_number(bytes, at, wide);
    let len = number(data, 0)?;
    if !len.is_multiple_of(2 * word) {
        return Err("invalid BSD archive symbol table length".into());
    }
    let entries = range(word, len, data.len())?;
    let size = number(data, entries.end)?;
    let names = &data[range(entries.end + word, size, data.len())?];
    data[entries]
        .chunks_exact(2 * word)
        .map(|record| {
            let name = names
                .get(number(record, 0)?..)
                .ok_or("BSD archive symbol name offset out of range")?;
            Ok((cstring(name)?, number(record, word)?))
        })
        .collect()
}

fn gnu(data: &[u8], wide: bool) -> Result<Symbols<'_>> {
    let word = if wide { 8 } else { 4 };
    let number = |bytes: &[u8], at| gnu_number(bytes, at, wide);
    let size = number(data, 0)?
        .checked_mul(word)
        .ok_or("GNU archive symbol table size overflows")?;
    let entries = range(word, size, data.len())?;
    let mut names = &data[entries.end..];
    data[entries]
        .chunks_exact(word)
        .map(|record| {
            let name = cstring(names)?;
            names = &names[name.len() + 1..];
            Ok((name, number(record, 0)?))
        })
        .collect()
}

fn owned(symbols: Symbols<'_>) -> OwnedSymbols {
    symbols
        .into_iter()
        .map(|(name, offset)| (name.to_vec(), offset))
        .collect()
}

fn bsd_number(bytes: &[u8], at: usize, wide: bool) -> Result<usize> {
    if wide {
        index(u64_at(bytes, at)?)
    } else {
        Ok(u32_at(bytes, at)? as usize)
    }
}

fn gnu_number(bytes: &[u8], at: usize, wide: bool) -> Result<usize> {
    if wide {
        index(u64::from_be_bytes(read(bytes, at)?))
    } else {
        Ok(u32::from_be_bytes(read(bytes, at)?) as usize)
    }
}

fn cstring(bytes: &[u8]) -> Result<&[u8]> {
    std::ffi::CStr::from_bytes_until_nul(bytes)
        .map(|name| name.to_bytes())
        .map_err(|_| "unterminated archive symbol name".into())
}

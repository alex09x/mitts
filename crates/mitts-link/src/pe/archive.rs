/*
 * Mitts Build — Windows COFF library archive reader
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, u32_at, Result};

#[derive(Clone, Copy)]
pub(super) struct Import<'a> {
    pub symbol: &'a [u8],
    pub library: &'a [u8],
    pub name: &'a [u8],
    pub ordinal: Option<u16>,
    pub code: bool,
}

pub(super) enum Member<'a> {
    Object(&'a [u8]),
    Import(Import<'a>),
}

pub(super) fn read(data: &[u8]) -> Result<Vec<Member<'_>>> {
    if !data.starts_with(b"!<arch>\n") {
        return Err("expected a COFF library archive".into());
    }
    let mut at = 8;
    let mut members = Vec::new();
    while at < data.len() {
        let header = &data[range(at, 60, data.len())?];
        if &header[58..60] != b"`\n" {
            return Err("invalid COFF archive member header".into());
        }
        let size = std::str::from_utf8(&header[48..58])
            .map_err(|_| "invalid COFF archive member size")?
            .trim()
            .parse::<usize>()
            .map_err(|_| "invalid COFF archive member size")?;
        let start = at.checked_add(60).ok_or("COFF archive offset overflows")?;
        let member = &data[range(start, size, data.len())?];
        let name = &header[..16];
        if name.starts_with(b"/ ") || name.starts_with(b"//") || name.starts_with(b"/SYM64/") {
            // Archive indexes and the long-name table are metadata.
        } else if crate::coff::Object::is_bigobj(member) {
            members.push(Member::Object(member));
        } else if member.starts_with(&[0, 0, 0xff, 0xff]) {
            members.push(Member::Import(import(member)?));
        } else if member.starts_with(&[0x64, 0x86]) {
            members.push(Member::Object(member));
        }
        at = start
            .checked_add(size)
            .and_then(|end| end.checked_add(end & 1))
            .ok_or("COFF archive offset overflows")?;
        if at > data.len() {
            return Err("truncated COFF archive padding".into());
        }
    }
    Ok(members)
}

fn import(data: &[u8]) -> Result<Import<'_>> {
    if u16_at(data, 6)? != 0x8664 {
        return Err("expected an AMD64 COFF import".into());
    }
    let data_size = u32_at(data, 12)? as usize;
    let payload = &data[range(20, data_size, data.len())?];
    let (symbol, rest) = take_string(payload)?;
    let (library, rest) = take_string(rest)?;
    let bits = u16_at(data, 18)?;
    let name_kind = (bits >> 2) & 7;
    let ordinal = (name_kind == 0).then_some(u16_at(data, 16)?);
    let name = match name_kind {
        0 | 1 => symbol,
        2 => symbol
            .strip_prefix(b"_")
            .or_else(|| symbol.strip_prefix(b"@"))
            .or_else(|| symbol.strip_prefix(b"?"))
            .unwrap_or(symbol),
        3 => {
            let name = symbol
                .strip_prefix(b"_")
                .or_else(|| symbol.strip_prefix(b"@"))
                .or_else(|| symbol.strip_prefix(b"?"))
                .unwrap_or(symbol);
            &name[..name.iter().position(|&c| c == b'@').unwrap_or(name.len())]
        }
        4 => take_string(rest)?.0,
        _ => return Err("unsupported COFF import name type".into()),
    };
    if symbol.is_empty() || library.is_empty() || name.is_empty() {
        return Err("empty COFF import name".into());
    }
    let kind = bits & 3;
    if kind > 2 {
        return Err("unsupported COFF import type".into());
    }
    Ok(Import {
        symbol,
        library,
        name,
        ordinal,
        code: kind == 0,
    })
}

fn take_string(data: &[u8]) -> Result<(&[u8], &[u8])> {
    let end = data
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("unterminated COFF import name")?;
    Ok((&data[..end], &data[end + 1..]))
}

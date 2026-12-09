/*
 * Mitts Link — BSD and GNU archive containers for Mach-O
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Archives are walked header by header. Indexed members' payloads are read
//! only when selected. Without an index, each Mach-O member is parsed to list
//! its symbols.

mod index;
mod source;

use std::ops::Range;

use crate::bytes::{range, Result};

use super::object::{label, Object};
pub(super) use source::{NotArchive, Source};

pub(super) struct Archive {
    source: Source,
    name: String,
    pub members: Vec<Member>,
}

pub(super) struct Member {
    name: String,
    data: Range<usize>,
    pub names: Vec<Vec<u8>>,
    parsed: Option<Object>,
}

impl Archive {
    pub fn read(mut source: Source, name: &str) -> Result<Self> {
        let members = members(&source, name)?;
        source.close()?;
        Ok(Self {
            source,
            name: name.to_owned(),
            members,
        })
    }

    pub fn load(&mut self, member: usize) -> Result<Object> {
        let member = &mut self.members[member];
        if let Some(object) = member.parsed.take() {
            return Ok(object);
        }
        self.source
            .reopen()
            .map_err(|error| format!("{}: {error}", member.name))?;
        member.parse(&self.source)
    }

    pub fn finish_reads(&mut self) -> Result<()> {
        self.source
            .close()
            .map_err(|error| format!("{}: {error}", self.name))
    }
}

impl Member {
    fn parse(&self, source: &Source) -> Result<Object> {
        let name = &self.name;
        let bytes = source
            .read(self.data.start, self.data.len())
            .map_err(|error| format!("{name}: {error}"))?;
        Object::parse(&bytes, name.clone()).map_err(|error| format!("{name}: {error}"))
    }
}

/// A member header: its trimmed raw name, payload and the next header.
struct Header {
    name: Vec<u8>,
    payload: Range<usize>,
    next: usize,
}

fn header(source: &Source, offset: usize) -> Result<Header> {
    let mut header = [0; 60];
    source.read_into(offset, &mut header)?;
    let (payload, next) = member_extent(source, offset, &header[48..])?;
    Ok(Header {
        name: trim_spaces(&header[..16]).to_vec(),
        payload,
        next,
    })
}

fn member_extent(source: &Source, offset: usize, tail: &[u8]) -> Result<(Range<usize>, usize)> {
    if &tail[10..] != b"`\n" {
        return Err("invalid Mach-O archive header".into());
    }
    let size = decimal(&tail[..10])?;
    let payload = range(offset + 60, size, source.len)?;
    let mut next = payload.end;
    if !next.is_multiple_of(2) {
        let mut padding = [0];
        if source.read_into(next, &mut padding).is_err() || padding[0] != b'\n' {
            return Err("invalid Mach-O archive padding".into());
        }
        next += 1;
    }
    Ok((payload, next))
}

/// Decodes a BSD `#1/N`, GNU `/N` or short member name and the data range
/// that follows a BSD name.
fn member_name(
    source: &Source,
    header: &Header,
    long_names: Option<&mut GnuNames>,
) -> Result<(String, Range<usize>)> {
    let payload = header.payload.clone();
    let name = header.name.as_slice();
    let (name, data) = if let Some(name_len) = name.strip_prefix(b"#1/") {
        let name_len = decimal(name_len)?;
        if name_len > payload.len() {
            return Err("truncated BSD member name".into());
        }
        (
            source.read(payload.start, name_len)?.into_owned(),
            payload.start + name_len..payload.end,
        )
    } else if let Some(index) = name.strip_prefix(b"/") {
        let names = long_names.ok_or("missing GNU archive name table")?;
        (names.read(source, decimal(index)?)?, payload)
    } else {
        (name.strip_suffix(b"/").unwrap_or(name).to_vec(), payload)
    };
    Ok((label(&name), data))
}

struct GnuNames {
    table: Range<usize>,
    window: Range<usize>,
    bytes: Vec<u8>,
}

impl GnuNames {
    fn read(&mut self, source: &Source, offset: usize) -> Result<Vec<u8>> {
        const WINDOW: usize = 4096;
        if offset >= self.table.len() {
            return Err("GNU archive name offset out of range".into());
        }
        let mut name = Vec::new();
        let mut at = offset;
        while at < self.table.len() {
            if !self.window.contains(&at) {
                let start = at / WINDOW * WINDOW;
                let end = start + WINDOW.min(self.table.len() - start);
                self.bytes.resize(end - start, 0);
                source.read_into(self.table.start + start, &mut self.bytes)?;
                self.window = start..end;
            }
            let bytes = &self.bytes[at - self.window.start..];
            if name.last() == Some(&b'/') && bytes[0] == b'\n' {
                name.pop();
                return Ok(name);
            }
            let end = bytes.windows(2).position(|pair| pair == b"/\n");
            let part = &bytes[..end.unwrap_or(bytes.len())];
            name.try_reserve(part.len())
                .map_err(|error| format!("GNU archive name allocation failed: {error}"))?;
            name.extend_from_slice(part);
            if end.is_some() {
                return Ok(name);
            }
            at = self.window.end;
        }
        Err("unterminated GNU archive member name".into())
    }
}

fn is_symdef(name: &str) -> bool {
    matches!(
        name,
        "__.SYMDEF" | "__.SYMDEF SORTED" | "__.SYMDEF_64" | "__.SYMDEF_64 SORTED"
    )
}

fn members(source: &Source, archive: &str) -> Result<Vec<Member>> {
    let len = source.len;
    let mut offset = crate::archive::MAGIC.len();
    let mut members = Vec::new();
    let mut offsets = Vec::new();
    let mut long_names = None;
    let mut symbol_index = None;
    while offset < len {
        let member_offset = offset;
        let entry = header(source, offset)?;
        offset = entry.next;
        let payload = entry.payload.clone();
        if entry.name == b"//" {
            long_names = Some(GnuNames {
                table: payload,
                window: 0..0,
                bytes: Vec::new(),
            });
            continue;
        }
        if matches!(entry.name.as_slice(), b"/" | b"/SYM64/") {
            symbol_index = Some(index::read_gnu(source, payload, entry.name == b"/SYM64/")?);
            continue;
        }
        let (name, data) = member_name(source, &entry, long_names.as_mut())?;
        if is_symdef(&name) {
            symbol_index = Some(index::read_bsd(source, data, name.contains("_64"))?);
        } else if name != "lib.rmeta" {
            offsets.push(member_offset);
            members.push(Member {
                name: format!("{archive}({name})"),
                data,
                names: Vec::new(),
                parsed: None,
            });
        }
    }
    if let Some(symbols) = symbol_index {
        for (name, offset) in symbols {
            let member = offsets.binary_search(&offset).map_err(|_| {
                format!("{archive}: symbol index refers to an invalid member offset")
            })?;
            members[member].names.push(name);
        }
    } else {
        for member in &mut members {
            let data = &member.data;
            let magic = data.start..data.start + data.len().min(4);
            if !Object::is_macho(&source.read(magic.start, magic.len())?) {
                continue;
            }
            let object = member.parse(source)?;
            member.names = object
                .symbols
                .iter()
                .filter(|symbol| symbol.external && symbol.kind.defines())
                .map(|symbol| symbol.name.clone())
                .collect();
            member.parsed = Some(object);
        }
    }
    Ok(members)
}

fn trim_spaces(mut bytes: &[u8]) -> &[u8] {
    while let Some(prefix) = bytes.strip_suffix(b" ") {
        bytes = prefix;
    }
    bytes
}

fn decimal(bytes: &[u8]) -> Result<usize> {
    std::str::from_utf8(trim_spaces(bytes))
        .map_err(|_| "invalid archive number")?
        .parse()
        .map_err(|_| "invalid archive number".into())
}

#[cfg(test)]
mod tests {
    use super::{members, Source};

    fn entry(name: &str, body: &[u8]) -> Vec<u8> {
        let mut entry = format!(
            "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            0,
            0,
            0,
            644,
            body.len()
        )
        .into_bytes();
        entry.extend_from_slice(body);
        if entry.len() % 2 == 1 {
            entry.push(b'\n');
        }
        entry
    }

    #[test]
    fn uses_the_last_symbol_index_and_the_preceding_name_table() {
        let mut archive = crate::archive::MAGIC.to_vec();
        archive.extend(entry("/", &0u32.to_be_bytes()));
        archive.extend(entry("//", b"before.o/\n"));
        archive.extend(entry("/0", b"unused"));
        archive.extend(entry("//", b"after.o/\n"));
        let member_offset = archive.len() as u32;
        archive.extend(entry("/0", b"selected"));
        let mut index = 1u32.to_be_bytes().to_vec();
        index.extend(member_offset.to_be_bytes());
        index.extend(b"_selected\0");
        archive.extend(entry("/", &index));
        let members = members(&Source::memory(archive).unwrap(), "lib.a").unwrap();
        assert_eq!(members[0].name, "lib.a(before.o)");
        assert!(members[0].names.is_empty());
        assert_eq!(members[1].name, "lib.a(after.o)");
        assert_eq!(members[1].names, [b"_selected".to_vec()]);
    }
}

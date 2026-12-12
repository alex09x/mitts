/*
 * Mitts Link — indexed Windows COFF import libraries
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{exports::Export, import_object, Result};

struct Member {
    names: Vec<Vec<u8>>,
    bytes: Vec<u8>,
}

fn short_import(name: &[u8], library: &[u8], data: bool) -> Result<Vec<u8>> {
    let size = name
        .len()
        .checked_add(library.len())
        .and_then(|n| n.checked_add(2))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("import name is too long")?;
    let mut bytes = Vec::new();
    bytes.extend(0u16.to_le_bytes());
    bytes.extend(0xffffu16.to_le_bytes());
    bytes.extend(0u16.to_le_bytes());
    bytes.extend(0x8664u16.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(size.to_le_bytes());
    bytes.extend(0u16.to_le_bytes());
    bytes.extend((4u16 | u16::from(data)).to_le_bytes()); // IMPORT_OBJECT_NAME and code/data kind
    bytes.extend(name);
    bytes.push(0);
    bytes.extend(library);
    bytes.push(0);
    Ok(bytes)
}

fn member(out: &mut Vec<u8>, name: &str, data: &[u8]) -> Result<()> {
    let size = data.len().to_string();
    if name.len() > 16 || size.len() > 10 {
        return Err("COFF archive member too large".into());
    }
    let header = format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 0);
    out.extend(header.as_bytes());
    out.extend(data);
    if !data.len().is_multiple_of(2) {
        out.push(b'\n');
    }
    Ok(())
}

pub(super) fn build(library: &[u8], exports: &[Export]) -> Result<Vec<u8>> {
    if library.is_empty() || library.contains(&0) {
        return Err("invalid import library name".into());
    }
    let stem = library
        .iter()
        .rposition(|&byte| byte == b'.')
        .map_or(library, |index| &library[..index]);
    if stem.is_empty() {
        return Err("invalid import library name".into());
    }
    let mut members: Vec<Member> = import_object::descriptors(library, stem)?
        .into_iter()
        .map(|(name, bytes)| Member {
            names: vec![name],
            bytes,
        })
        .collect();
    for export in exports {
        let mut indirect = b"__imp_".to_vec();
        indirect.extend(&export.name);
        let mut names = vec![indirect];
        if !export.data {
            names.push(export.name.clone());
        }
        members.push(Member {
            names,
            bytes: short_import(&export.name, library, export.data)?,
        });
    }
    let mut names = std::collections::HashSet::new();
    if members
        .iter()
        .flat_map(|member| &member.names)
        .any(|name| !names.insert(name))
    {
        return Err("conflicting import library symbols".into());
    }
    let count = members.iter().map(|m| m.names.len()).sum::<usize>();
    let index_size = 4usize
        .checked_add(count.checked_mul(4).ok_or("archive index too large")?)
        .and_then(|size| {
            members
                .iter()
                .flat_map(|m| &m.names)
                .try_fold(size, |n, name| n.checked_add(name.len() + 1))
        })
        .ok_or("archive index too large")?;
    let mut offset = 8usize
        .checked_add(60 + index_size + index_size % 2)
        .ok_or("archive too large")?;
    let mut offsets = Vec::new();
    for member in &members {
        let member_offset = u32::try_from(offset).map_err(|_| "archive too large")?;
        offsets.extend(std::iter::repeat_n(member_offset, member.names.len()));
        offset = offset
            .checked_add(60 + member.bytes.len() + member.bytes.len() % 2)
            .ok_or("archive too large")?;
    }
    let mut index = Vec::new();
    index.extend(
        u32::try_from(count)
            .map_err(|_| "archive index too large")?
            .to_be_bytes(),
    );
    for offset in offsets {
        index.extend(offset.to_be_bytes());
    }
    for name in members.iter().flat_map(|m| &m.names) {
        index.extend(name);
        index.push(0);
    }
    let mut result = b"!<arch>\n".to_vec();
    member(&mut result, "/", &index)?;
    for object in members {
        member(&mut result, "import.obj/", &object.bytes)?;
    }
    Ok(result)
}

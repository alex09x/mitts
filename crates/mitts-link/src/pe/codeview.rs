/*
 * Mitts Link — CodeView record framing for PDB generation
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::{
    bytes::{range, u16_at, u32_at, Result},
    coff::Object,
};

pub(super) fn is_section(name: &[u8]) -> bool {
    matches!(name, b".debug$S" | b".debug$T" | b".debug$P" | b".debug$F")
}

pub(super) fn signature(bytes: &[u8]) -> Result<()> {
    if u32_at(bytes, 0)? != 4 {
        return Err("unsupported CodeView signature".into());
    }
    Ok(())
}

pub(super) fn symbols(bytes: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    signature(bytes)?;
    let mut at = 4usize;
    let mut sections = Vec::new();
    while at < bytes.len() {
        let kind = u32_at(bytes, at)?;
        let length = usize::try_from(u32_at(
            bytes,
            at.checked_add(4).ok_or("CodeView offset overflows")?,
        )?)
        .map_err(|_| "CodeView subsection length overflows")?;
        let start = at.checked_add(8).ok_or("CodeView offset overflows")?;
        let data = &bytes[range(start, length, bytes.len())?];
        at = start
            .checked_add(length)
            .and_then(|end| end.checked_add(3))
            .map(|end| end & !3)
            .ok_or("CodeView subsection offset overflows")?;
        if at > bytes.len() {
            return Err("truncated CodeView subsection padding".into());
        }
        sections.push((kind, data));
    }
    Ok(sections)
}

pub(super) fn types(bytes: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    signature(bytes)?;
    let mut at = 4usize;
    let mut records = Vec::new();
    while at < bytes.len() {
        let length = usize::from(u16_at(bytes, at)?);
        if length < 2 {
            return Err("invalid CodeView type record length".into());
        }
        let start = at.checked_add(2).ok_or("CodeView offset overflows")?;
        let record = &bytes[range(start, length, bytes.len())?];
        at = start
            .checked_add(length)
            .ok_or("CodeView offset overflows")?;
        records.push((u16_at(record, 0)?, &record[2..]));
    }
    Ok(records)
}

pub(super) fn checksums<'a>(bytes: &[u8], strings: &'a [u8]) -> Result<Vec<&'a [u8]>> {
    let mut at = 0usize;
    let mut files = Vec::new();
    while at < bytes.len() {
        let header = &bytes[range(at, 6, bytes.len())?];
        let name =
            usize::try_from(u32_at(header, 0)?).map_err(|_| "CodeView string offset overflows")?;
        let tail = strings
            .get(name..)
            .ok_or("invalid CodeView source filename offset")?;
        let length = tail
            .iter()
            .position(|&byte| byte == 0)
            .ok_or("unterminated CodeView source filename")?;
        files.push(&tail[..length]);
        let next = at
            .checked_add(6)
            .and_then(|n| n.checked_add(usize::from(header[4])))
            .and_then(|n| n.checked_add(3))
            .map(|n| n & !3)
            .ok_or("CodeView checksum offset overflows")?;
        if next > bytes.len() {
            return Err("truncated CodeView checksum record".into());
        }
        at = next;
    }
    Ok(files)
}

pub(super) fn validate(objects: &[Object<'_>]) -> Result<()> {
    for object in objects {
        let mut subsections = Vec::new();
        for section in &object.sections {
            if section.data.is_empty() {
                continue;
            }
            match section.name {
                b".debug$S" => subsections.extend(symbols(section.data)?),
                b".debug$T" => {
                    types(section.data)?;
                }
                _ => {}
            }
        }
        let strings = subsections
            .iter()
            .find(|(kind, _)| *kind == 0xf3)
            .map(|(_, data)| *data);
        for (_, data) in subsections.iter().filter(|(kind, _)| *kind == 0xf4) {
            let strings = strings.ok_or("CodeView checksum table has no string table")?;
            checksums(data, strings)?;
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{checksums, symbols, types};
    use crate::coff::Object;
    use std::{fs, process::Command};

    #[test]
    fn validates_codeview_emitted_by_clang_and_rejects_truncation() {
        let dir = std::env::temp_dir().join(format!("mitts-codeview-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let object = dir.join("sample.obj");
        fs::write(&source, "int sample(int x) { return x + 42; }\n").unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let bytes = fs::read(object).unwrap();
        let object = Object::parse(&bytes).unwrap();
        let symbols_section = object
            .sections
            .iter()
            .find(|section| section.name == b".debug$S")
            .unwrap();
        let types_section = object
            .sections
            .iter()
            .find(|section| section.name == b".debug$T")
            .unwrap();
        let sections = symbols(symbols_section.data).unwrap();
        assert!(!sections.is_empty());
        assert!(!types(types_section.data).unwrap().is_empty());
        let strings = sections.iter().find(|(kind, _)| *kind == 0xf3).unwrap().1;
        let files = sections.iter().find(|(kind, _)| *kind == 0xf4).unwrap().1;
        assert!(checksums(files, strings)
            .unwrap()
            .iter()
            .any(|name| name.ends_with(b"sample.c")));
        assert!(checksums(files, &[]).is_err());
        assert!(symbols(&symbols_section.data[..symbols_section.data.len() - 1]).is_err());
        assert!(types(&types_section.data[..types_section.data.len() - 1]).is_err());
        assert!(symbols(&[0, 0, 0, 0]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

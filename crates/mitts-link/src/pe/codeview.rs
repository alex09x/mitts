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

fn signature(bytes: &[u8]) -> Result<()> {
    if u32_at(bytes, 0)? != 4 {
        return Err("unsupported CodeView signature".into());
    }
    Ok(())
}

fn symbols(bytes: &[u8]) -> Result<usize> {
    signature(bytes)?;
    let mut at = 4usize;
    let mut count = 0usize;
    while at < bytes.len() {
        let length = usize::try_from(u32_at(
            bytes,
            at.checked_add(4).ok_or("CodeView offset overflows")?,
        )?)
        .map_err(|_| "CodeView subsection length overflows")?;
        let start = at.checked_add(8).ok_or("CodeView offset overflows")?;
        range(start, length, bytes.len())?;
        at = start
            .checked_add(length)
            .and_then(|end| end.checked_add(3))
            .map(|end| end & !3)
            .ok_or("CodeView subsection offset overflows")?;
        if at > bytes.len() {
            return Err("truncated CodeView subsection padding".into());
        }
        count += 1;
    }
    Ok(count)
}

fn types(bytes: &[u8]) -> Result<usize> {
    signature(bytes)?;
    let mut at = 4usize;
    let mut count = 0usize;
    while at < bytes.len() {
        let length = usize::from(u16_at(bytes, at)?);
        if length < 2 {
            return Err("invalid CodeView type record length".into());
        }
        let start = at.checked_add(2).ok_or("CodeView offset overflows")?;
        range(start, length, bytes.len())?;
        at = start
            .checked_add(length)
            .ok_or("CodeView offset overflows")?;
        count += 1;
    }
    Ok(count)
}

pub(super) fn validate(objects: &[Object<'_>]) -> Result<()> {
    for section in objects.iter().flat_map(|object| &object.sections) {
        if section.data.is_empty() {
            continue;
        }
        match section.name {
            b".debug$S" => {
                symbols(section.data)?;
            }
            b".debug$T" => {
                types(section.data)?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{symbols, types};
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
        assert!(symbols(symbols_section.data).unwrap() > 0);
        assert!(types(types_section.data).unwrap() > 0);
        assert!(symbols(&symbols_section.data[..symbols_section.data.len() - 1]).is_err());
        assert!(types(&types_section.data[..types_section.data.len() - 1]).is_err());
        assert!(symbols(&[0, 0, 0, 0]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

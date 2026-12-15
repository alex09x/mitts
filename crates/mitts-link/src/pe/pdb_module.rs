/*
 * Mitts Link — PDB module stream assembly
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::codeview;
use crate::bytes::{range, u16_at, Result};
use std::collections::HashMap;

pub(super) struct Module {
    pub bytes: Vec<u8>,
    pub symbol_bytes: u32,
    pub c13_bytes: u32,
}

// Inputs must already have their address relocations applied.
pub(super) fn build(
    sections: &[&[u8]],
    names: &HashMap<Vec<u8>, u32>,
    type_map: &[super::pdb_type_merge::Index],
    types: &[(u16, &[u8])],
) -> Result<Module> {
    let mut subsections = Vec::new();
    for section in sections {
        subsections.extend(codeview::symbols(section)?);
    }
    let strings = subsections
        .iter()
        .find(|(kind, _)| *kind == 0xf3)
        .map(|(_, bytes)| *bytes)
        .unwrap_or(&[]);
    let mut symbols = 4u32.to_le_bytes().to_vec();
    let mut c13 = Vec::new();
    for &(kind, bytes) in &subsections {
        if kind & 0x8000_0000 != 0 {
            continue;
        }
        match kind {
            0xf1 => {
                let mut at = 0usize;
                let mut data = Vec::new();
                while at < bytes.len() {
                    let size = usize::from(u16_at(bytes, at)?);
                    if size < 2 {
                        return Err("invalid CodeView symbol record".into());
                    }
                    let start = at
                        .checked_add(2)
                        .ok_or("CodeView symbol offset overflows")?;
                    range(start, size, bytes.len())?;
                    let end = start
                        .checked_add(size)
                        .ok_or("CodeView symbol offset overflows")?;
                    if u16_at(bytes, start)? == 0x1176 {
                        static NOTED: std::sync::atomic::AtomicBool =
                            std::sync::atomic::AtomicBool::new(false);
                        if !NOTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            eprintln!("note: PDB omits unsupported CodeView S_STATICLOCAL records");
                        }
                    } else {
                        let record_start = data.len();
                        data.extend_from_slice(&bytes[at..end]);
                        while !data.len().is_multiple_of(4) {
                            data.push(0);
                        }
                        let length = u16::try_from(data.len() - record_start - 2)
                            .map_err(|_| "PDB symbol record is too large")?;
                        data[record_start..record_start + 2].copy_from_slice(&length.to_le_bytes());
                    }
                    at = end;
                }
                super::pdb_file_static::rewrite(&mut data, strings, names)?;
                if let Err(error) = super::pdb_symbols::rewrite(&mut data, type_map, types) {
                    return Err(super::pdb_symbol_support::diagnose(bytes, type_map, types)?
                        .unwrap_or(error));
                }
                symbols.extend(data);
            }
            0xf3 => {} // Object-local strings are replaced by the PDB /names stream.
            0xf2 | 0xf4 | 0xf6 => {
                let mut data = bytes.to_vec();
                if kind == 0xf4 {
                    let sources = codeview::checksums(bytes, strings)?;
                    let mut at = 0usize;
                    for source in sources {
                        let offset = names
                            .get(source)
                            .ok_or("CodeView filename is missing from the PDB string table")?;
                        data[at..at + 4].copy_from_slice(&offset.to_le_bytes());
                        let size = usize::from(data[at + 4]);
                        at = at
                            .checked_add(6 + size)
                            .and_then(|n| n.checked_add(3))
                            .map(|n| n & !3)
                            .ok_or("CodeView checksum offset overflows")?;
                    }
                } else if kind == 0xf6 {
                    super::pdb_symbols::rewrite_inlinees(&mut data, type_map)?;
                }
                c13.extend(kind.to_le_bytes());
                c13.extend(
                    u32::try_from(data.len())
                        .map_err(|_| "CodeView subsection is too large")?
                        .to_le_bytes(),
                );
                c13.extend(data);
                while !c13.len().is_multiple_of(4) {
                    c13.push(0);
                }
            }
            _ => return Err(format!("unsupported CodeView subsection {kind:#x}")),
        }
    }
    super::pdb_scope::rewrite(&mut symbols)?;
    let symbol_bytes =
        u32::try_from(symbols.len()).map_err(|_| "PDB module symbols are too large")?;
    let c13_bytes = u32::try_from(c13.len()).map_err(|_| "PDB module lines are too large")?;
    symbols.extend(c13);
    symbols.extend(0u32.to_le_bytes()); // no global-reference records yet
    Ok(Module {
        bytes: symbols,
        symbol_bytes,
        c13_bytes,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::build;
    use crate::{
        coff::Object,
        pe::{codeview, pdb_names},
    };
    use std::{collections::HashMap, fs, process::Command};

    #[test]
    fn aligns_unaligned_object_symbol_records_in_pdb() {
        let mut section = 4u32.to_le_bytes().to_vec();
        section.extend_from_slice(&0xf1u32.to_le_bytes());
        section.extend_from_slice(&15u32.to_le_bytes());
        section.extend_from_slice(&[7, 0, 1, 0x11, 0, 0, 0, 0, 0, 4, 0, 0x24, 0x11, 0, 0]);
        section.push(0);
        let module = build(&[&section], &HashMap::new(), &[], &[]).unwrap();
        assert_eq!(module.symbol_bytes, 24);
        assert_eq!(
            u16::from_le_bytes(module.bytes[4..6].try_into().unwrap()),
            10
        );
        assert_eq!(
            u16::from_le_bytes(module.bytes[16..18].try_into().unwrap()),
            6
        );
        #[cfg(target_os = "linux")]
        {
            let pdb = super::super::pdb_writer::build(
                &[super::super::pdb_writer::Input {
                    name: "unaligned",
                    object: "unaligned",
                    symbols: vec![&section],
                    types: None,
                }],
                [3; 16],
            )
            .unwrap();
            let path = std::env::temp_dir()
                .join(format!("mitts-pdb-unaligned-{}.pdb", std::process::id()));
            fs::write(&path, pdb).unwrap();
            let output = Command::new("llvm-pdbutil")
                .args(["dump", "--symbols"])
                .arg(&path)
                .output()
                .unwrap();
            fs::remove_file(path).unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && !text.contains("Error while processing"),
                "{output:?}"
            );
            assert!(
                text.contains("S_OBJNAME") && text.contains("S_UNAMESPACE"),
                "{text}"
            );
        }
    }

    #[test]
    fn omits_only_undocumented_static_local_records() {
        let mut section = 4u32.to_le_bytes().to_vec();
        section.extend_from_slice(&0xf1u32.to_le_bytes());
        section.extend_from_slice(&10u32.to_le_bytes());
        section.extend_from_slice(&[2, 0, 0x76, 0x11, 4, 0, 0x24, 0x11, 0, 0]);
        section.extend_from_slice(&[0, 0]);
        let module = build(&[&section], &HashMap::new(), &[], &[]).unwrap();
        assert_eq!(module.symbol_bytes, 12);
        assert_eq!(&module.bytes[4..12], &[6, 0, 0x24, 0x11, 0, 0, 0, 0]);
        section[14] = 0x77;
        assert!(build(&[&section], &HashMap::new(), &[], &[]).is_err());
    }

    #[test]
    fn builds_module_stream_from_clang_codeview() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-module-{}", std::process::id()));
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
        let raw = fs::read(object).unwrap();
        let object = Object::parse(&raw).unwrap();
        let sections = object
            .sections
            .iter()
            .filter(|section| section.name == b".debug$S")
            .map(|section| section.data)
            .collect::<Vec<_>>();
        let subsections = sections
            .iter()
            .flat_map(|section| codeview::symbols(section).unwrap())
            .collect::<Vec<_>>();
        let strings = subsections
            .iter()
            .find(|(kind, _)| *kind == 0xf3)
            .unwrap()
            .1;
        let checksums = subsections
            .iter()
            .find(|(kind, _)| *kind == 0xf4)
            .unwrap()
            .1;
        let sources = codeview::checksums(checksums, strings).unwrap();
        let (_, offsets) = pdb_names::build(&sources).unwrap();
        let names = sources
            .iter()
            .zip(offsets)
            .map(|(name, offset)| (name.to_vec(), offset))
            .collect::<HashMap<_, _>>();
        let type_section = object
            .sections
            .iter()
            .find(|s| s.name == b".debug$T")
            .unwrap();
        let types = codeview::types(type_section.data).unwrap();
        let merged = super::super::pdb_type_merge::merge(&[types.clone(), types.clone()]).unwrap();
        let module = build(&sections, &names, &merged.maps[1], &types).unwrap();
        assert_eq!(&module.bytes[..4], &4u32.to_le_bytes());
        assert!(module.symbol_bytes > 4 && module.c13_bytes > 0);
        let build_info = types.iter().position(|(kind, _)| *kind == 0x1603).unwrap();
        let expected = merged.maps[1][build_info].value.to_le_bytes();
        assert!(module.bytes[4..module.symbol_bytes as usize]
            .windows(6)
            .any(|record| record[..2] == 0x114cu16.to_le_bytes() && record[2..] == expected));
        assert_eq!(
            module.bytes.len(),
            (module.symbol_bytes + module.c13_bytes + 4) as usize
        );
        assert!(build(&sections, &HashMap::new(), &merged.maps[1], &types).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

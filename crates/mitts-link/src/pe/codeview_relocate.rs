/*
 * Mitts Link — relocation of COFF CodeView subsections
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{placement::Placement, relocate, segments::Segment};
use crate::{
    bytes::{range, Result},
    coff::Object,
};
use std::collections::HashMap;

pub(super) fn collect(
    objects: &[Object<'_>],
    placements: &[Vec<Option<Placement>>],
    definitions: &HashMap<&[u8], (usize, usize)>,
    imports: &HashMap<Vec<u8>, u32>,
    segments: &[Segment],
    live: &[Vec<bool>],
) -> Result<Vec<(usize, usize, Vec<u8>)>> {
    let mut result = Vec::new();
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if section.name != b".debug$S" || section.data.is_empty() {
                continue;
            }
            let mut owner = sid;
            let mut depth = 0;
            while let Some(comdat) = object.sections[owner]
                .comdat
                .filter(|comdat| comdat.selection == 5)
            {
                if depth == object.sections.len() {
                    return Err("cyclic CodeView COMDAT association".into());
                }
                owner = usize::try_from(comdat.associative_section)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .filter(|&parent| parent < object.sections.len())
                    .ok_or("invalid CodeView COMDAT association")?;
                depth += 1;
            }
            if owner != sid && !live[oid][owner] {
                continue;
            }
            let mut bytes = section.data.to_vec();
            for relocation in &section.relocations {
                if relocation.kind == 0 {
                    continue;
                }
                let width = match relocation.kind {
                    3 | 11 => 4,
                    10 => 2,
                    kind => return Err(format!("unsupported CodeView relocation {kind:#x}")),
                };
                let at = range(relocation.offset as usize, width, bytes.len())?;
                let (rva, output_section) = relocate::symbol_rva(
                    objects,
                    placements,
                    definitions,
                    imports,
                    oid,
                    relocation.symbol,
                )?;
                let value = match relocation.kind {
                    3 => {
                        i128::from(rva)
                            + i128::from(i32::from_le_bytes(bytes[at.clone()].try_into().unwrap()))
                    }
                    10 | 11 => {
                        let index = output_section
                            .and_then(|section| usize::from(section).checked_sub(1))
                            .ok_or("CodeView relocation target has no output section")?;
                        let segment = segments
                            .get(index)
                            .ok_or("invalid CodeView output section")?;
                        if relocation.kind == 10 {
                            (index as i128 + 1)
                                + i128::from(i16::from_le_bytes(
                                    bytes[at.clone()].try_into().unwrap(),
                                ))
                        } else {
                            i128::from(rva) - i128::from(segment.place.rva)
                                + i128::from(i32::from_le_bytes(
                                    bytes[at.clone()].try_into().unwrap(),
                                ))
                        }
                    }
                    _ => unreachable!(),
                };
                if width == 2 {
                    bytes[at].copy_from_slice(
                        &u16::try_from(value)
                            .map_err(|_| "CodeView section index overflows")?
                            .to_le_bytes(),
                    );
                } else {
                    bytes[at].copy_from_slice(
                        &u32::try_from(value)
                            .map_err(|_| "CodeView relocation overflows")?
                            .to_le_bytes(),
                    );
                }
            }
            result.push((oid, sid, bytes));
        }
    }
    Ok(result)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::collect;
    use crate::{
        coff::Object,
        pe::{comdat, entry, segments},
    };
    use std::{collections::HashMap, fs, process::Command};

    #[test]
    fn relocates_real_codeview_section_and_symbol_offsets() {
        let dir = std::env::temp_dir().join(format!("mitts-cv-reloc-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("input.s");
        let object = dir.join("input.obj");
        fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n .space 4\n ret\n.globl sample\nsample:\n ret\n.section .debug$S,\"dr\"\n.long 4\n.long 0xf1\n.long 6\n.secrel32 sample\n.secidx sample\n.p2align 2\n").unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let bytes = fs::read(object).unwrap();
        let objects = [Object::parse(&bytes).unwrap()];
        let live = comdat::select(&objects).unwrap();
        let groups = segments::groups(&objects, &live, &[]).unwrap();
        let layout = segments::place(&objects, &groups, 512).unwrap();
        let definitions = entry::definitions(&objects, &live).unwrap();
        let relocated = collect(
            &objects,
            &layout.placements,
            &definitions,
            &HashMap::new(),
            &layout.segments,
            &live,
        )
        .unwrap();
        assert_eq!(relocated.len(), 1);
        assert_eq!(
            u32::from_le_bytes(relocated[0].2[12..16].try_into().unwrap()),
            5
        );
        assert_eq!(
            u16::from_le_bytes(relocated[0].2[16..18].try_into().unwrap()),
            1
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

/*
 * Mitts Link — prepare matching PE and PDB debug data
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{
    codeview_relocate, pdb_dbi_layout, pdb_debug, pdb_writer, placement::Placement,
    segments::Segment,
};
use crate::{bytes::Result, coff::Object};
use std::collections::HashMap;

pub(super) struct Input<'a, 'b> {
    pub objects: &'a [Object<'b>],
    pub placements: &'a [Vec<Option<Placement>>],
    pub definitions: &'a HashMap<&'b [u8], (usize, usize)>,
    pub imports: &'a HashMap<Vec<u8>, u32>,
    pub segments: &'a [Segment],
    pub live: &'a [Vec<bool>],
    pub section_headers: &'a [u8],
    pub sources: &'a [super::pdb_source::Source],
}

pub(super) struct Output {
    pub directory: [u8; 28],
    pub codeview: Vec<u8>,
    pub pdb: Vec<u8>,
}

pub(super) fn build(
    input: &Input<'_, '_>,
    path: &[u8],
    image: &[u8],
    data_rva: u32,
    data_offset: u32,
) -> Result<Output> {
    if !input.section_headers.len().is_multiple_of(40) {
        return Err("invalid PE section header table".into());
    }
    let relocated = codeview_relocate::collect_for_pdb(
        input.objects,
        input.placements,
        input.definitions,
        input.imports,
        input.segments,
        input.live,
        input.section_headers,
    )?;
    let mut selected = Vec::new();
    for (oid, object) in input.objects.iter().enumerate() {
        if object
            .sections
            .iter()
            .any(|section| section.name == b".debug$T" && !section.data.is_empty())
            || relocated.iter().any(|(id, _, _)| *id == oid)
        {
            selected.push(oid);
        }
    }
    let names = selected
        .iter()
        .map(|oid| format!("module-{oid}"))
        .collect::<Vec<_>>();
    let mut modules = Vec::new();
    for (index, &oid) in selected.iter().enumerate() {
        let object = &input.objects[oid];
        let types = object
            .sections
            .iter()
            .filter(|section| section.name == b".debug$T" && !section.data.is_empty())
            .collect::<Vec<_>>();
        if types.len() > 1 {
            return Err("multiple CodeView type tables in one module are unsupported".into());
        }
        modules.push(pdb_writer::Input {
            name: &names[index],
            object: &names[index],
            symbols: relocated
                .iter()
                .filter(|(id, _, _)| *id == oid)
                .map(|(_, _, bytes)| bytes.as_slice())
                .collect(),
            types: types.first().map(|section| section.data),
        });
    }
    let sections = input
        .section_headers
        .as_chunks::<40>()
        .0
        .iter()
        .map(|header| pdb_dbi_layout::Section {
            size: u32::from_le_bytes(header[8..12].try_into().unwrap()),
            characteristics: u32::from_le_bytes(header[36..40].try_into().unwrap()),
        })
        .collect::<Vec<_>>();
    let mut contributions = Vec::new();
    for (index, &oid) in selected.iter().enumerate() {
        let module = u16::try_from(index).map_err(|_| "too many PDB modules")?;
        for (sid, section) in input.objects[oid].sections.iter().enumerate() {
            let Some(place) = input
                .placements
                .get(oid)
                .and_then(|p| p.get(sid))
                .copied()
                .flatten()
            else {
                continue;
            };
            let index = usize::from(place.section)
                .checked_sub(1)
                .ok_or("invalid PDB contribution section")?;
            let header = input
                .section_headers
                .get(index * 40..index * 40 + 40)
                .ok_or("invalid PDB contribution section")?;
            let section_rva = u32::from_le_bytes(header[12..16].try_into().unwrap());
            let offset = place
                .rva
                .checked_sub(section_rva)
                .ok_or("invalid PDB contribution address")?;
            contributions.push(pdb_dbi_layout::Contribution {
                section: place.section,
                offset,
                size: place.size,
                characteristics: section.characteristics,
                module,
            });
        }
    }
    let mut publics = Vec::new();
    for (&name, &(oid, sid)) in input.definitions {
        let object = input.objects.get(oid).ok_or("invalid PDB public object")?;
        let symbol = object
            .symbols
            .get(sid)
            .and_then(Option::as_ref)
            .ok_or("invalid PDB public symbol")?;
        let section = usize::try_from(symbol.section)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .ok_or("invalid PDB public section")?;
        let Some(place) = input
            .placements
            .get(oid)
            .and_then(|p| p.get(section))
            .copied()
            .flatten()
        else {
            continue;
        };
        if symbol.value > place.size {
            return Err("PDB public symbol is outside its section".into());
        }
        let index = usize::from(place.section)
            .checked_sub(1)
            .ok_or("invalid PDB public section")?;
        let header = input
            .section_headers
            .get(index * 40..index * 40 + 40)
            .ok_or("invalid PDB public section")?;
        let section_rva = u32::from_le_bytes(header[12..16].try_into().unwrap());
        let offset = place
            .rva
            .checked_sub(section_rva)
            .and_then(|n| n.checked_add(symbol.value))
            .ok_or("invalid PDB public address")?;
        let code = object.sections[section].characteristics & 0x2000_0000 != 0;
        let function = symbol.symbol_type & 0x30 == 0x20;
        publics.push(super::pdb_publics::Public {
            name,
            section: place.section,
            offset,
            flags: u32::from(code) | (u32::from(function) << 1),
        });
    }
    let layout = pdb_writer::ImageLayout {
        sections: &sections,
        contributions: &contributions,
        section_headers: input.section_headers,
        publics: &publics,
        injected: input.sources,
    };
    let provisional = pdb_writer::build_with_layout(&modules, [0; 16], &layout)?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"mitts-pdb-v1\0");
    for part in [image, path, provisional.as_slice()] {
        let length = u64::try_from(part.len()).map_err(|_| "PDB identity input is too large")?;
        hash.update(&length.to_le_bytes());
        hash.update(part);
    }
    let mut guid = [0u8; 16];
    guid.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    let pdb = pdb_writer::build_with_layout(&modules, guid, &layout)?;
    let (directory, codeview) = pdb_debug::encode(guid, path, data_rva, data_offset)?;
    Ok(Output {
        directory,
        codeview,
        pdb,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::pe::{comdat, entry, segments};
    use std::{fs, process::Command};

    #[test]
    fn matches_pe_codeview_guid_to_relocated_pdb() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-image-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut raws = Vec::new();
        for name in ["first", "second"] {
            let source = dir.join(format!("{name}.c"));
            let object = dir.join(format!("{name}.obj"));
            fs::write(&source, format!("int {name}(int n) {{ return n + 1; }}\n")).unwrap();
            let result = Command::new("clang")
                .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
                .arg(source)
                .arg("-o")
                .arg(&object)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            raws.push(fs::read(object).unwrap());
        }
        let objects = raws
            .iter()
            .map(|raw| Object::parse(raw).unwrap())
            .collect::<Vec<_>>();
        let live = comdat::select(&objects).unwrap();
        let groups = segments::groups(&objects, &live, &[]).unwrap();
        let layout = segments::place(&objects, &groups, 512).unwrap();
        let definitions = entry::definitions(&objects, &live).unwrap();
        let mut headers = Vec::new();
        for segment in &layout.segments {
            let mut header = [0u8; 40];
            let len = segment.name.len().min(8);
            header[..len].copy_from_slice(&segment.name[..len]);
            header[8..12].copy_from_slice(&segment.place.size.to_le_bytes());
            header[12..16].copy_from_slice(&segment.place.rva.to_le_bytes());
            header[36..40].copy_from_slice(&segment.flags.to_le_bytes());
            headers.extend(header);
        }
        let imports = HashMap::new();
        let input = Input {
            objects: &objects,
            placements: &layout.placements,
            definitions: &definitions,
            imports: &imports,
            segments: &layout.segments,
            live: &live,
            section_headers: &headers,
            sources: &[],
        };
        let result = build(&input, b"sample.pdb", b"linked image", 0x1234, 0x5678).unwrap();
        assert_eq!(&result.codeview[..4], b"RSDS");
        assert_eq!(
            u32::from_le_bytes(result.directory[20..24].try_into().unwrap()),
            0x1234
        );
        let changed = build(
            &input,
            b"sample.pdb",
            b"different linked image",
            0x1234,
            0x5678,
        )
        .unwrap();
        assert_ne!(&result.codeview[4..20], &changed.codeview[4..20]);
        let path = dir.join("result.pdb");
        let info = dir.join("info.bin");
        fs::write(&path, result.pdb).unwrap();
        let export = Command::new("llvm-pdbutil")
            .args(["export", "--stream=1"])
            .arg(format!("--out={}", info.display()))
            .arg(&path)
            .output()
            .unwrap();
        assert!(export.status.success(), "{export:?}");
        assert_eq!(&fs::read(info).unwrap()[12..28], &result.codeview[4..20]);
        let dump = Command::new("llvm-pdbutil")
            .args([
                "dump",
                "--modules",
                "--section-contribs",
                "--publics",
                "--public-extras",
                "-l",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(dump.status.success(), "{dump:?}");
        let dump = String::from_utf8_lossy(&dump.stdout);
        for expected in [
            "module-0",
            "module-1",
            "first.c",
            "second.c",
            "SC[.text]",
            "S_PUB32",
            "first",
            "second",
        ] {
            assert!(dump.contains(expected), "missing {expected}: {dump}");
        }
        let publics = Command::new("llvm-pdbutil")
            .args(["dump", "--publics"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(publics.status.success(), "{publics:?}");
        let publics = String::from_utf8_lossy(&publics.stdout);
        assert!(
            publics.contains("first") && publics.contains("second"),
            "{publics}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

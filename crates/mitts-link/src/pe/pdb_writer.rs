/*
 * Mitts Link — PDB stream assembly
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{
    codeview, msf, pdb_dbi, pdb_dbi_layout, pdb_info, pdb_module, pdb_names, pdb_publics,
    pdb_type_merge, pdb_types,
};
use crate::bytes::Result;
use std::collections::HashMap;

pub(super) struct Input<'a> {
    pub name: &'a str,
    pub object: &'a str,
    pub symbols: Vec<&'a [u8]>,
    pub types: Option<&'a [u8]>,
}

// Address relocations must be applied before these sections are passed in.
// The executable debug directory is still required before this writer is used.
pub(super) fn build(inputs: &[Input<'_>], guid: [u8; 16]) -> Result<Vec<u8>> {
    assemble(inputs, guid, None)
}

pub(super) struct ImageLayout<'a> {
    pub sections: &'a [pdb_dbi_layout::Section],
    pub contributions: &'a [pdb_dbi_layout::Contribution],
    pub section_headers: &'a [u8],
    pub publics: &'a [pdb_publics::Public<'a>],
}

pub(super) fn build_with_layout(
    inputs: &[Input<'_>],
    guid: [u8; 16],
    layout: &ImageLayout<'_>,
) -> Result<Vec<u8>> {
    assemble(inputs, guid, Some(layout))
}

fn assemble(
    inputs: &[Input<'_>],
    guid: [u8; 16],
    layout: Option<&ImageLayout<'_>>,
) -> Result<Vec<u8>> {
    let mut records = Vec::new();
    let mut sources = Vec::new();
    let mut all_sources = Vec::new();
    for input in inputs {
        records.push(match input.types {
            Some(types) => codeview::types(types)?,
            None => Vec::new(),
        });
        let mut subsections = Vec::new();
        for section in &input.symbols {
            subsections.extend(codeview::symbols(section)?);
        }
        let strings = subsections
            .iter()
            .filter(|(kind, _)| *kind == 0xf3)
            .map(|(_, data)| *data)
            .collect::<Vec<_>>();
        if strings.len() > 1 {
            return Err("multiple CodeView string tables in one module are unsupported".into());
        }
        if subsections.iter().filter(|(kind, _)| *kind == 0xf4).count() > 1 {
            return Err("multiple CodeView checksum tables in one module are unsupported".into());
        }
        let mut files = Vec::new();
        for (_, data) in subsections.iter().filter(|(kind, _)| *kind == 0xf4) {
            for name in codeview::checksums(data, strings.first().copied().unwrap_or(&[]))? {
                let text =
                    std::str::from_utf8(name).map_err(|_| "CodeView source path is not UTF-8")?;
                files.push(text);
                all_sources.push(name);
            }
        }
        sources.push(files);
    }
    let merged = pdb_type_merge::merge(&records)?;
    let (names_stream, offsets) = pdb_names::build(&all_sources)?;
    let names = all_sources
        .into_iter()
        .zip(offsets)
        .map(|(name, offset)| (name.to_vec(), offset))
        .collect::<HashMap<_, _>>();
    let modules = inputs
        .iter()
        .enumerate()
        .map(|(i, input)| pdb_module::build(&input.symbols, &names, &merged.maps[i], &records[i]))
        .collect::<Result<Vec<_>>>()?;
    let mut descriptions = Vec::new();
    for (i, (input, module)) in inputs.iter().zip(&modules).enumerate() {
        let stream = u16::try_from(i.checked_add(6).ok_or("PDB stream index overflows")?)
            .map_err(|_| "too many PDB module streams")?;
        if stream == u16::MAX {
            return Err("too many PDB module streams".into());
        }
        descriptions.push(pdb_dbi::Module {
            name: input.name,
            object: input.object,
            stream,
            symbol_bytes: module.symbol_bytes,
            c13_bytes: module.c13_bytes,
            sources: &sources[i],
        });
    }
    let mut public_streams = None;
    let dbi = if let Some(layout) = layout {
        let expected = layout
            .sections
            .len()
            .checked_mul(40)
            .ok_or("PDB section headers are too large")?;
        if layout.section_headers.len() != expected {
            return Err("invalid PDB section header count".into());
        }
        for (section, header) in layout
            .sections
            .iter()
            .zip(layout.section_headers.as_chunks::<40>().0.iter())
        {
            let size = u32::from_le_bytes(header[8..12].try_into().unwrap());
            let flags = u32::from_le_bytes(header[36..40].try_into().unwrap());
            if size != section.size || flags != section.characteristics {
                return Err("PDB section headers do not match section map".into());
            }
        }
        let index = u16::try_from(
            modules
                .len()
                .checked_add(6)
                .ok_or("PDB stream index overflows")?,
        )
        .map_err(|_| "too many PDB streams")?;
        let mut map =
            pdb_dbi_layout::build(layout.sections, layout.contributions, inputs.len(), index)?;
        public_streams = pdb_publics::add_to_layout(&mut map, layout.publics, index)?;
        pdb_dbi::build_with_layout(&descriptions, &map)?
    } else {
        pdb_dbi::build(&descriptions)?
    };
    let type_refs = merged
        .types
        .iter()
        .map(|(kind, data)| (*kind, data.as_slice()))
        .collect::<Vec<_>>();
    let item_refs = merged
        .items
        .iter()
        .map(|(kind, data)| (*kind, data.as_slice()))
        .collect::<Vec<_>>();
    let types = pdb_types::build(&type_refs)?;
    let items = pdb_types::build(&item_refs)?;
    let info = pdb_info::build(guid, 0, &[(b"/names", 5)])?;
    let mut streams = vec![
        None,
        Some(info.as_slice()),
        Some(types.as_slice()),
        Some(dbi.as_slice()),
        Some(items.as_slice()),
        Some(names_stream.as_slice()),
    ];
    streams.extend(modules.iter().map(|module| Some(module.bytes.as_slice())));
    if let Some(layout) = layout {
        streams.push(Some(layout.section_headers));
    }
    if let Some(publics) = &public_streams {
        streams.push(Some(&publics.publics));
        streams.push(Some(&publics.records));
    }
    msf::build(&streams)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::coff::Object;
    use crate::pe::{codeview_relocate, comdat, entry, segments};
    use std::{fs, process::Command};

    #[test]
    fn llvm_reads_assembled_pdb_streams_from_two_clang_objects() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-writer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut raws = Vec::new();
        for name in ["first", "second"] {
            let source = dir.join(format!("{name}.c"));
            let object = dir.join(format!("{name}.obj"));
            fs::write(
                &source,
                format!(
                    "struct Item {{ int n; }}; int {name}(struct Item *p) {{ return p->n; }}\n"
                ),
            )
            .unwrap();
            let output = Command::new("clang")
                .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
                .arg(source)
                .arg("-o")
                .arg(&object)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            raws.push(fs::read(object).unwrap());
        }
        let objects = raws
            .iter()
            .map(|bytes| Object::parse(bytes).unwrap())
            .collect::<Vec<_>>();
        let live = comdat::select(&objects).unwrap();
        let groups = segments::groups(&objects, &live, &[]).unwrap();
        let placed = segments::place(&objects, &groups, 512).unwrap();
        let definitions = entry::definitions(&objects, &live).unwrap();
        let relocated = codeview_relocate::collect(
            &objects,
            &placed.placements,
            &definitions,
            &HashMap::new(),
            &placed.segments,
            &live,
        )
        .unwrap();
        let inputs = objects
            .iter()
            .enumerate()
            .map(|(i, object)| Input {
                name: if i == 0 { "first" } else { "second" },
                object: if i == 0 { "first.obj" } else { "second.obj" },
                symbols: relocated
                    .iter()
                    .filter(|(oid, _, _)| *oid == i)
                    .map(|(_, _, bytes)| bytes.as_slice())
                    .collect(),
                types: object
                    .sections
                    .iter()
                    .find(|s| s.name == b".debug$T")
                    .map(|s| s.data),
            })
            .collect::<Vec<_>>();
        let sections = placed
            .segments
            .iter()
            .map(|segment| pdb_dbi_layout::Section {
                size: segment.place.size,
                characteristics: segment.flags,
            })
            .collect::<Vec<_>>();
        let mut headers = Vec::new();
        for segment in &placed.segments {
            let mut header = [0u8; 40];
            let len = segment.name.len().min(8);
            header[..len].copy_from_slice(&segment.name[..len]);
            header[8..12].copy_from_slice(&segment.place.size.to_le_bytes());
            header[12..16].copy_from_slice(&segment.place.rva.to_le_bytes());
            header[36..40].copy_from_slice(&segment.flags.to_le_bytes());
            headers.extend(header);
        }
        let mut contributions = Vec::new();
        for (oid, object) in objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if let Some(place) = placed.placements[oid][sid] {
                    let segment = &placed.segments[usize::from(place.section) - 1];
                    contributions.push(pdb_dbi_layout::Contribution {
                        section: place.section,
                        offset: place.rva - segment.place.rva,
                        size: place.size,
                        characteristics: section.characteristics,
                        module: oid as u16,
                    });
                }
            }
        }
        let layout = ImageLayout {
            sections: &sections,
            contributions: &contributions,
            section_headers: &headers,
            publics: &[],
        };
        let pdb = build_with_layout(&inputs, [0x42; 16], &layout).unwrap();
        let path = dir.join("result.pdb");
        fs::write(&path, pdb).unwrap();
        let result = Command::new("llvm-pdbutil")
            .args([
                "dump",
                "--modules",
                "--files",
                "--types",
                "--symbols",
                "--section-contribs",
                "--section-map",
                "--section-headers",
                "-l",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let dump = String::from_utf8_lossy(&result.stdout);
        for (oid, object) in objects.iter().enumerate() {
            let name = if oid == 0 {
                b"first".as_slice()
            } else {
                b"second".as_slice()
            };
            let function = object
                .symbols
                .iter()
                .flatten()
                .find(|symbol| symbol.name == name)
                .unwrap();
            let place = placed.placements[oid][(function.section - 1) as usize].unwrap();
            let segment = &placed.segments[usize::from(place.section) - 1];
            let offset = place.rva - segment.place.rva + function.value;
            let address = format!("{:04X}:{:08X}-", place.section, offset);
            assert!(
                dump.contains(&address),
                "missing relocated line address {address}: {dump}"
            );
        }
        for name in [
            "first.obj",
            "second.obj",
            "first.c",
            "second.c",
            "first",
            "second",
            "Item",
            "SC[.text]",
        ] {
            assert!(dump.contains(name), "missing {name}: {dump}");
        }
        let mut procedure_count = 0;
        let mut lines = dump.lines();
        while let Some(line) = lines.next() {
            if line.contains("S_GPROC32") {
                let details = lines.next().unwrap();
                let end = details
                    .split("end = ")
                    .nth(1)
                    .unwrap()
                    .split(',')
                    .next()
                    .unwrap()
                    .trim()
                    .parse::<u32>()
                    .unwrap();
                assert!(end > 0, "missing PDB procedure scope end: {details}");
                procedure_count += 1;
            }
        }
        assert_eq!(procedure_count, 2);
        assert!(build_with_layout(
            &inputs,
            [0; 16],
            &ImageLayout {
                section_headers: &[],
                ..layout
            }
        )
        .is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

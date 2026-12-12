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
    codeview, msf, pdb_dbi, pdb_dbi_layout, pdb_info, pdb_module, pdb_names, pdb_type_merge,
    pdb_types,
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
        let map =
            pdb_dbi_layout::build(layout.sections, layout.contributions, inputs.len(), index)?;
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
    msf::build(&streams)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::coff::Object;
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
        let inputs = objects
            .iter()
            .enumerate()
            .map(|(i, object)| Input {
                name: if i == 0 { "first" } else { "second" },
                object: if i == 0 { "first.obj" } else { "second.obj" },
                symbols: object
                    .sections
                    .iter()
                    .filter(|s| s.name == b".debug$S")
                    .map(|s| s.data)
                    .collect(),
                types: object
                    .sections
                    .iter()
                    .find(|s| s.name == b".debug$T")
                    .map(|s| s.data),
            })
            .collect::<Vec<_>>();
        let sections = [pdb_dbi_layout::Section {
            size: 0x1000,
            characteristics: 0x6000_0020,
        }];
        let contributions = [pdb_dbi_layout::Contribution {
            section: 1,
            offset: 0x20,
            size: 0x30,
            characteristics: 0x6000_0020,
            module: 0,
        }];
        let mut headers = [0u8; 40];
        headers[..5].copy_from_slice(b".text");
        headers[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        headers[12..16].copy_from_slice(&0x1000u32.to_le_bytes());
        headers[36..40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        let layout = ImageLayout {
            sections: &sections,
            contributions: &contributions,
            section_headers: &headers,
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

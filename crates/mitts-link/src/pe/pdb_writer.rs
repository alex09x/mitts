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
    pdb_source, pdb_type_merge, pdb_types,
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
    pub injected: &'a [pdb_source::Source],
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
    let mut servers = Vec::with_capacity(inputs.len());
    let mut loaded = std::collections::HashMap::new();
    for input in inputs {
        let records = match input.types {
            Some(types) => codeview::types(types)?,
            None => Vec::new(),
        };
        if records.iter().any(|(kind, _)| *kind == 0xfffe) {
            return Err("unsupported CodeView type record 0xfffe".into());
        }
        let server = if let Some(&(0x1515, body)) = records.first() {
            if records.len() != 1 {
                return Err("mixed CodeView type-server records are unsupported".into());
            }
            let identity = body
                .get(..20)
                .ok_or("truncated CodeView type-server record")?
                .to_vec();
            let server = if let Some(server) = loaded.get(&identity) {
                std::sync::Arc::clone(server)
            } else {
                let server = std::sync::Arc::new(super::pdb_type_server::load(body)?);
                loaded.insert(identity, std::sync::Arc::clone(&server));
                server
            };
            Some(server)
        } else {
            None
        };
        servers.push(server);
    }
    let mut records = Vec::new();
    let mut sources = Vec::new();
    let mut all_sources = Vec::new();
    let mut unsupported_symbols = std::collections::BTreeSet::new();
    for (input, server) in inputs.iter().zip(&servers) {
        let module_records = if let Some(server) = server {
            let mut module = vec![(0xfffe, server.marker.as_slice())];
            module.extend(
                server
                    .types
                    .iter()
                    .map(|(kind, body)| (*kind, body.as_slice())),
            );
            module.extend(
                server
                    .items
                    .iter()
                    .map(|(kind, body)| (*kind, body.as_slice())),
            );
            module
        } else {
            match input.types {
                Some(types) => codeview::types(types)?,
                None => Vec::new(),
            }
        };
        records.push(module_records);
        let mut subsections = Vec::new();
        for section in &input.symbols {
            subsections.extend(codeview::symbols(section)?);
        }
        for (_, data) in subsections.iter().filter(|(kind, _)| *kind == 0xf1) {
            super::pdb_symbol_support::collect(data, &mut unsupported_symbols)?;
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
        for (_, data) in subsections.iter().filter(|(kind, _)| *kind == 0xf1) {
            for name in
                super::pdb_file_static::names(data, strings.first().copied().unwrap_or(&[]))?
            {
                all_sources.push(name);
            }
        }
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
    if !unsupported_symbols.is_empty() {
        let kinds = unsupported_symbols
            .iter()
            .map(|kind| format!("{kind:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("unsupported CodeView symbol records: {kinds}"));
    }
    let injected = layout.map_or(&[][..], |layout| layout.injected);
    for source in injected {
        all_sources.push(source.name.as_bytes());
        all_sources.push(source.normalized.as_bytes());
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
    let source_header = if injected.is_empty() {
        None
    } else {
        Some(pdb_source::header(injected, &names)?)
    };
    let source_names = injected
        .iter()
        .map(pdb_source::Source::stream_name)
        .collect::<Vec<_>>();
    let mut streams = vec![
        None,
        None,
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
    let mut named = vec![(b"/names".as_slice(), 5u32)];
    if let Some(header) = &source_header {
        let index = u32::try_from(streams.len()).map_err(|_| "too many PDB streams")?;
        named.push((b"/src/headerblock", index));
        streams.push(Some(header));
        for (source, name) in injected.iter().zip(&source_names) {
            let index = u32::try_from(streams.len()).map_err(|_| "too many PDB streams")?;
            named.push((name.as_bytes(), index));
            streams.push(Some(&source.data));
        }
    }
    let mut info = pdb_info::build(guid, 0, &named)?;
    if !merged.items.is_empty() {
        info.extend(20140508u32.to_le_bytes()); // VC140: IPI stream is present
    }
    streams[1] = Some(&info);
    msf::build(&streams)
}

#[cfg(all(test, target_os = "linux"))]
#[path = "pdb_writer_tests.rs"]
mod tests;

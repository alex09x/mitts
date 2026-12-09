/*
 * Mitts Link — Build a Mach-O executable and its link-edit payload
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

use super::commands::{self, align, push_u64, push_words, Header, PAGE};
use super::compact_unwind::Unwind;
use super::export_trie::{self, Export};
use super::layout::{Layout, Segment};
use super::live::LiveSections;
use super::object::padded;
use super::options::Options;
use super::relocate::{self, Fixups, Slots};
use super::resolve::{Inputs, Target};

pub(super) fn link(options: &Options, inputs: &Inputs) -> Result<Vec<u8>> {
    if !inputs
        .libraries
        .iter()
        .any(|lib| lib.install_name == "/usr/lib/libSystem.B.dylib")
    {
        return Err("Mach-O executables need the SDK's libSystem (-lSystem)".into());
    }
    let live = LiveSections::new(inputs, options)?;
    let unwind = Unwind::new(inputs, &live)?;
    let slots = Slots::new(inputs, &live, &unwind.personalities)?;
    let layout = Layout::new(
        inputs,
        &live,
        slots.count(),
        slots.stubs,
        unwind.size(),
        options,
    )?;
    let entry = if options.dylib {
        None
    } else {
        Some(entry(options, inputs, &layout)?)
    };
    let mut bytes = layout.contents(inputs, &live)?;
    let mut fixups = relocate::apply(inputs, &layout, &slots, &live, &mut bytes)?;
    unwind.write(&mut bytes, &layout, &slots)?;
    let symbols = symbols(options, inputs, &layout, &live, &fixups)?;
    let rebase = append_opcodes(&mut bytes, &mut fixups.rebase)?;
    let bind = append_opcodes(&mut bytes, &mut fixups.bind)?;
    fixups.weak_binds.sort_unstable();
    let mut weak_opcodes = Vec::new();
    for symbol in &symbols.strong_overrides {
        weak_opcodes.push(0x48);
        weak_opcodes.extend_from_slice(symbol);
        weak_opcodes.push(0);
    }
    for (name, segment, offset, addend) in fixups.weak_binds {
        commands::bind(
            &mut weak_opcodes,
            segment,
            offset,
            None,
            name,
            false,
            addend,
        );
    }
    let weak_bind = append_opcodes(&mut bytes, &mut weak_opcodes)?;
    let exports = export_trie::encode(&symbols.exports)?;
    let exports = if exports.is_empty() {
        (0, 0)
    } else {
        append(&mut bytes, &exports)?
    };
    let symtab = append(&mut bytes, &symbols.entries)?;
    let strtab = append(&mut bytes, &symbols.names)?;
    let size = bytes.len() - layout.file_end;
    let header = commands::header(
        &Header {
            segments: &layout.segments,
            groups: &layout.groups,
            libraries: &inputs.libraries,
            linkedit: Segment {
                name: padded(b"__LINKEDIT"),
                address: layout.vm_end,
                offset: layout.file_end,
                size: align(size, PAGE)? as u64,
                file_size: size,
                protection: 1,
                flags: 0,
                groups: 0..0,
            },
            entry,
            rebase,
            bind,
            weak_bind,
            exports,
            symbols: (symtab.0, (symbols.entries.len() / 16) as u32),
            strings: strtab,
            definitions: symbols.definitions,
            weak_definitions: !symbols.strong_overrides.is_empty()
                || symbols.exports.iter().any(|symbol| symbol.flags & 4 != 0),
        },
        options,
        layout.text_start,
        &bytes,
    )?;
    bytes[..header.len()].copy_from_slice(&header);
    Ok(bytes)
}

fn entry(options: &Options, inputs: &Inputs, layout: &Layout) -> Result<u64> {
    let Target::Section {
        object,
        section,
        offset,
        ..
    } = inputs.entry(&options.entry)?
    else {
        return Err("Mach-O entry must be a defined text symbol".into());
    };
    let entry = layout.section(object, section, offset as usize)?;
    let input_section = &inputs.objects[object].sections[section];
    if input_section.segment != padded(b"__TEXT")
        || input_section.flags & 0x8000_0400 == 0
        || offset >= input_section.size as u64
    {
        return Err("Mach-O entry is outside executable text".into());
    }
    Ok(entry.address)
}

fn append_opcodes(output: &mut Vec<u8>, opcodes: &mut Vec<u8>) -> Result<(u32, u32)> {
    if opcodes.is_empty() {
        return Ok((0, 0));
    }
    opcodes.push(0);
    append(output, opcodes)
}

fn append(output: &mut Vec<u8>, data: &[u8]) -> Result<(u32, u32)> {
    let start = align(output.len(), 8)?;
    output.resize(start, 0);
    output.extend_from_slice(data);
    let start = u32::try_from(start).map_err(|_| "Mach-O link-edit offset is too large")?;
    let len = u32::try_from(data.len()).map_err(|_| "Mach-O link-edit block is too large")?;
    Ok((start, len))
}

struct Symbols<'a> {
    entries: Vec<u8>,
    names: Vec<u8>,
    definitions: u32,
    exports: Vec<Export<'a>>,
    strong_overrides: Vec<&'a [u8]>,
}

fn symbols<'a>(
    options: &Options,
    inputs: &'a Inputs,
    layout: &Layout,
    live: &LiveSections,
    fixups: &Fixups<'_>,
) -> Result<Symbols<'a>> {
    let mut names = vec![0];
    let mut symbols = Vec::new();
    let mut defined: Vec<_> = inputs.exports()
        .filter(|(_, target, _)| !matches!(*target, Target::Section { object, section, .. } if !live.contains(object, section)))
        .collect();
    defined.sort_unstable_by_key(|(name, _, _)| *name);
    let definitions = u32::try_from(defined.len()).map_err(|_| "too many Mach-O symbols")?;
    let mut exports = Vec::new();
    let mut strong_overrides = Vec::new();
    for (name, target, weak) in defined {
        let (kind, section) = match target {
            Target::Section {
                object,
                section,
                offset,
                ..
            } => (
                0x0f,
                layout.section(object, section, offset as usize)?.section,
            ),
            Target::Absolute(_) => (0x03, 0),
            Target::Import { .. } | Target::ImageBase => unreachable!(),
        };
        let address = layout.address(target)?;
        let desc = if weak { 0x80 } else { 0 };
        nlist(&mut symbols, &mut names, name, kind, section, desc, address)?;
        if inputs.should_export(options, name, weak) {
            if !weak && inputs.overrides_weak(name) {
                strong_overrides.push(name);
            }
            let kind = match target {
                Target::Absolute(_) => 2,
                Target::Section {
                    object, section, ..
                } if inputs.objects[object].sections[section].kind()
                    == super::object::THREAD_DESCRIPTORS =>
                {
                    1
                }
                _ => 0,
            };
            exports.push(Export {
                name,
                flags: kind | if weak { 4 } else { 0 },
                offset: if kind == 2 {
                    address
                } else {
                    address - layout.base
                },
            });
        }
    }
    for (&(name, ordinal), &weak) in &fixups.imports {
        let desc = ((ordinal + 1) as u16) << 8 | if weak { 0x40 } else { 0 };
        nlist(&mut symbols, &mut names, name, 0x01, 0, desc, 0)?;
    }
    names.resize(align(names.len(), 8)?, 0);
    Ok(Symbols {
        entries: symbols,
        names,
        definitions,
        exports,
        strong_overrides,
    })
}

fn nlist(
    symbols: &mut Vec<u8>,
    names: &mut Vec<u8>,
    name: &[u8],
    kind: u8,
    section: u8,
    desc: u16,
    value: u64,
) -> Result<()> {
    let offset = u32::try_from(names.len()).map_err(|_| "Mach-O string table is too large")?;
    push_words(symbols, &[offset]);
    symbols.extend_from_slice(&[kind, section]);
    symbols.extend_from_slice(&desc.to_le_bytes());
    push_u64(symbols, value);
    names.extend_from_slice(name);
    names.push(0);
    Ok(())
}

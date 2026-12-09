/*
 * Mitts Link — Objective-C selector call stubs on ARM64
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeSet;

use crate::bytes::Result;

use super::super::object::{padded, Object, Relocation, Section, Symbol, SymbolKind};
use super::Inputs;

const PREFIX: &[u8] = b"_objc_msgSend$";
pub(super) const MESSAGE_SENDER: &[u8] = b"_objc_msgSend";

fn unresolved_selectors(inputs: &Inputs) -> impl Iterator<Item = &[u8]> {
    inputs
        .objects
        .iter()
        .flat_map(|o| &o.symbols)
        .filter(|symbol| symbol.external && !symbol.weak && symbol.kind == SymbolKind::Undefined)
        .map(|symbol| symbol.name.as_slice())
        .filter(|name| {
            name.starts_with(PREFIX)
                && !inputs.definitions.contains_key(*name)
                && !inputs
                    .libraries
                    .iter()
                    .any(|library| library.symbols.contains_key(*name))
        })
}

pub(super) fn needs_stubs(inputs: &Inputs) -> bool {
    unresolved_selectors(inputs).next().is_some()
}

pub(super) fn install(inputs: &mut Inputs) -> Result<()> {
    let pending: BTreeSet<_> = unresolved_selectors(inputs).collect();
    if pending.is_empty() {
        return Ok(());
    }
    let image_info = padded(b"__objc_imageinfo");
    let existing_image_info = inputs.objects.iter().enumerate().find_map(|(oid, object)| {
        object
            .sections
            .iter()
            .position(|section| {
                section.name == image_info && section.segment.starts_with(b"__DATA")
            })
            .map(|sid| (oid, sid))
    });
    let mut object = Object {
        name: "Objective-C selector stubs".into(),
        sections: Vec::new(),
        symbols: vec![symbol(MESSAGE_SENDER.to_vec(), SymbolKind::Undefined, true)],
        auto_link: Vec::new(),
        subsections: false,
    };
    for name in pending {
        let selector = &name[PREFIX.len()..];
        if selector.is_empty() {
            return Err("empty selector in Objective-C call stub".into());
        }
        add_stub(&mut object, name, selector);
    }
    if existing_image_info.is_none() {
        object.sections.push(section(
            b"__DATA",
            b"__objc_imageinfo",
            2,
            0,
            vec![0; 8],
            Vec::new(),
        ));
    }
    inputs.include(object)
}

fn add_stub(object: &mut Object, name: &[u8], selector: &[u8]) {
    let text = object.sections.len();
    let string = object.symbols.len() + 1;
    let pointer = string + 1;
    object.symbols.extend([
        symbol(name.to_vec(), SymbolKind::Section(text), true),
        symbol(Vec::new(), SymbolKind::Section(text + 1), false),
        symbol(Vec::new(), SymbolKind::Section(text + 2), false),
    ]);

    // x0 already holds the receiver. Load the registered selector into x1
    // and tail-branch through the ordinary import stub for objc_msgSend.
    let instructions: Vec<_> = [0x9000_0001u32, 0xf940_0021, 0x1400_0000]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let mut selector = selector.to_vec();
    selector.push(0);
    object.sections.extend([
        section(
            b"__TEXT",
            b"__objc_stubs",
            2,
            0x8000_0400,
            instructions,
            vec![
                relocation(0, pointer, 4, 3, true),
                relocation(4, pointer, 4, 4, false),
                relocation(8, 0, 4, 2, true),
            ],
        ),
        section(b"__TEXT", b"__objc_methname", 0, 2, selector, Vec::new()),
        section(
            b"__DATA",
            b"__objc_selrefs",
            3,
            5,
            vec![0; 8],
            vec![relocation(0, string, 8, 0, false)],
        ),
    ]);
}

fn relocation(
    offset: usize,
    number: usize,
    width: usize,
    kind: u8,
    pc_relative: bool,
) -> Relocation {
    Relocation {
        offset,
        number,
        width,
        kind,
        external: true,
        pc_relative,
    }
}

fn symbol(name: Vec<u8>, kind: SymbolKind, external: bool) -> Symbol {
    Symbol {
        name,
        kind,
        value: 0,
        external,
        private: true,
        weak: false,
        no_dead_strip: false,
        alt_entry: false,
    }
}

fn section(
    segment: &[u8],
    name: &[u8],
    align: u32,
    flags: u32,
    data: Vec<u8>,
    relocations: Vec<Relocation>,
) -> Section {
    Section {
        segment: padded(segment),
        name: padded(name),
        address: 0,
        size: data.len(),
        align,
        align_bias: 0,
        flags,
        data,
        relocations,
        personalities: Vec::new(),
        frames: Vec::new(),
    }
}

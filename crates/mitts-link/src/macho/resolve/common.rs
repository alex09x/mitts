/*
 * Mitts Link — Mach-O tentative symbol allocation
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use crate::bytes::{index, Result};

use super::super::object::{padded, Section, Symbol, SymbolKind, ZEROFILL};
use super::Inputs;

pub(super) fn replace(old: &Symbol, new: &Symbol) -> Option<bool> {
    match (old.kind, new.kind) {
        (SymbolKind::Common { .. }, SymbolKind::Common { .. }) => Some(new.value > old.value),
        (SymbolKind::Common { .. }, _) => Some(true),
        (_, SymbolKind::Common { .. }) => Some(false),
        _ => None,
    }
}

pub(super) fn allocate(inputs: &mut Inputs) -> Result<()> {
    let mut winners: Vec<_> = inputs
        .definitions
        .values()
        .copied()
        .filter(|&(oid, sid)| {
            matches!(
                inputs.objects[oid].symbols[sid].kind,
                SymbolKind::Common { .. }
            )
        })
        .collect();
    if winners.is_empty() {
        return Ok(());
    }
    winners.sort_unstable();
    let mut requirements: HashMap<_, _> = winners.iter().map(|&id| (id, (0, false))).collect();
    for symbol in inputs.objects.iter().flat_map(|object| &object.symbols) {
        let SymbolKind::Common { align, retain } = symbol.kind else {
            continue;
        };
        if let Some((alignment, kept)) = inputs
            .definitions
            .get(&symbol.name)
            .and_then(|id| requirements.get_mut(id))
        {
            *alignment = (*alignment).max(align);
            *kept |= retain;
        }
    }
    // A separate piece for each common lets the normal section liveness pass
    // drop unreferenced storage and the layout pass merge only retained pieces.
    for (oid, sid) in winners {
        let object = &mut inputs.objects[oid];
        let symbol = &mut object.symbols[sid];
        let (align, retain) = requirements[&(oid, sid)];
        let size = index(symbol.value)?;
        symbol.value = 0;
        symbol.kind = SymbolKind::Section(object.sections.len());
        symbol.weak = false;
        object.sections.push(Section {
            segment: padded(b"__DATA"),
            name: padded(b"__common"),
            address: 0,
            size,
            align,
            align_bias: 0,
            flags: u32::from(ZEROFILL) | if retain { 0x1000_0000 } else { 0 },
            data: Vec::new(),
            relocations: Vec::new(),
            personalities: Vec::new(),
            frames: Vec::new(),
        });
    }
    Ok(())
}

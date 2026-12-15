/*
 * Mitts Link — Global offset table for static ELF executables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod symbol_slots;

use std::collections::HashMap;
use std::num::NonZeroUsize;

use self::symbol_slots::{SymbolRow, SymbolSlots};
use crate::bytes::Result;
use crate::image::{put, Image};
use crate::imports::{Binding, Imports};
use crate::link::LinkTarget;
use crate::object::Object;
use crate::pie::Pie;
use crate::tls;

pub const GOTPCREL: u32 = 9;
pub const GOTPCRELX: u32 = 41;
pub const REX_GOTPCRELX: u32 = 42;
const SLOT_BYTES: usize = 8;

#[derive(Default)]
pub struct Got<'a> {
    slots: Vec<Slot<'a>>,
    defined: SymbolSlots,
    external: SymbolSlots,
    runtime: HashMap<Binding, SymbolRow>,
    weak: HashMap<&'a [u8], SymbolRow>,
    null: SymbolRow,
    words: usize,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum SlotKind {
    Address,
    ThreadOffset,
    DynamicIndex,
    Module,
    TlsDescriptor,
}

impl SlotKind {
    pub fn for_relocation(kind: u32) -> Option<Self> {
        match kind {
            GOTPCREL | GOTPCRELX | REX_GOTPCRELX => Some(Self::Address),
            tls::GOTTPOFF => Some(Self::ThreadOffset),
            tls::TLSGD => Some(Self::DynamicIndex),
            tls::TLSLD => Some(Self::Module),
            _ => None,
        }
    }

    fn words(self) -> usize {
        match self {
            Self::Address | Self::ThreadOffset => 1,
            Self::DynamicIndex | Self::Module | Self::TlsDescriptor => 2,
        }
    }
}

struct Slot<'a> {
    target: LinkTarget<'a>,
    kind: SlotKind,
    index: usize,
    requester: usize,
}

impl<'a> Got<'a> {
    pub fn reserve(&mut self, kind: SlotKind, target: LinkTarget<'a>, requester: usize) {
        let entry = match target {
            LinkTarget::Defined(oid, sid) => self.defined.entry(oid, sid, kind),
            LinkTarget::External(Binding::Library { library, symbol }) => {
                self.external.entry(library, symbol, kind)
            }
            LinkTarget::External(binding) => {
                &mut self.runtime.entry(binding).or_default()[kind as usize]
            }
            LinkTarget::WeakUndefined(name) => {
                &mut self.weak.entry(name).or_default()[kind as usize]
            }
            LinkTarget::Null => &mut self.null[kind as usize],
        };
        if entry.is_none() {
            self.slots.push(Slot {
                target,
                kind,
                index: self.words,
                requester,
            });
            *entry = NonZeroUsize::new(self.slots.len());
            self.words += kind.words();
        }
    }

    pub fn size(&self) -> Result<u64> {
        self.words
            .checked_mul(SLOT_BYTES)
            .map(|bytes| bytes as u64)
            .ok_or_else(|| "GOT size overflows".into())
    }

    pub fn loader_relocation_count(&self, objects: &[Object<'_>], shared: bool) -> usize {
        self.slots
            .iter()
            .map(|slot| {
                let Slot { target, kind, .. } = *slot;
                let external = matches!(target, LinkTarget::External(_));
                match kind {
                    SlotKind::Address => usize::from(target.image_relative(objects) || external),
                    SlotKind::ThreadOffset => usize::from(
                        external || (shared && matches!(target, LinkTarget::Defined(..))),
                    ),
                    SlotKind::Module | SlotKind::TlsDescriptor => 1,
                    SlotKind::DynamicIndex => 1 + usize::from(external),
                }
            })
            .sum()
    }

    pub fn needs_static_tls(&self) -> bool {
        self.slots.iter().any(|slot| {
            slot.kind == SlotKind::ThreadOffset
                && matches!(
                    slot.target,
                    LinkTarget::External(_) | LinkTarget::Defined(..)
                )
        })
    }

    pub fn write(
        &self,
        image: &mut Image,
        objects: &[Object<'_>],
        names: &[String],
        imports: &Imports,
        mut pie: Option<&mut Pie<'_>>,
    ) -> Result<()> {
        if let Some(offset) = image.got_offset {
            for slot in &self.slots {
                let at = offset + slot.index * SLOT_BYTES;
                write_slot(
                    image,
                    objects,
                    imports,
                    pie.as_deref_mut(),
                    at,
                    slot.target,
                    slot.kind,
                )
                .map_err(|error| format!("{}: {error}", names[slot.requester]))?;
            }
        }
        Ok(())
    }

    pub fn slot_address(
        &self,
        image: &Image,
        kind: SlotKind,
        target: LinkTarget<'a>,
    ) -> Result<u64> {
        let offset = image.got_offset.ok_or("GOT was not laid out")?;
        let index = match target {
            LinkTarget::Defined(oid, sid) => self.defined.get(oid, sid, kind),
            LinkTarget::External(Binding::Library { library, symbol }) => {
                self.external.get(library, symbol, kind)
            }
            LinkTarget::External(binding) => self
                .runtime
                .get(&binding)
                .and_then(|row| row[kind as usize]),
            LinkTarget::WeakUndefined(name) => {
                self.weak.get(name).and_then(|row| row[kind as usize])
            }
            LinkTarget::Null => self.null[kind as usize],
        }
        .ok_or("missing GOT slot for relocation")?;
        let slot = &self.slots[index.get() - 1];
        Ok(image.base + (offset + slot.index * SLOT_BYTES) as u64)
    }
}

fn write_slot(
    image: &mut Image,
    objects: &[Object<'_>],
    imports: &Imports,
    pie: Option<&mut Pie<'_>>,
    at: usize,
    target: LinkTarget<'_>,
    kind: SlotKind,
) -> Result<()> {
    match (kind, target) {
        (SlotKind::TlsDescriptor, target) => {
            let pie = pie.ok_or("TLS descriptors require dynamic ELF")?;
            let (symbol, addend) = match target {
                LinkTarget::External(binding) => (imports.symbol_index(binding)?, 0),
                _ => (0, target.tls_offset(image, objects)?),
            };
            pie.import(at as u64, symbol, crate::elf::AARCH64_TLSDESC, addend)
        }
        (
            SlotKind::Address | SlotKind::ThreadOffset | SlotKind::DynamicIndex,
            LinkTarget::External(binding),
        ) => {
            let pie = pie.ok_or("external GOT slot requires PIE")?;
            let symbol = imports.symbol_index(binding)?;
            match kind {
                SlotKind::Address => pie.import(at as u64, symbol, pie.machine.dynamic_got(), 0),
                SlotKind::ThreadOffset => {
                    pie.import(at as u64, symbol, pie.machine.tls_thread_offset(), 0)
                }
                SlotKind::DynamicIndex => {
                    pie.import(at as u64, symbol, pie.machine.tls_module(), 0)?;
                    pie.import(
                        (at + SLOT_BYTES) as u64,
                        symbol,
                        pie.machine.tls_dynamic_offset(),
                        0,
                    )
                }
                SlotKind::Module | SlotKind::TlsDescriptor => unreachable!(),
            }
        }
        (SlotKind::Address, _) => {
            let value = target.address(image, objects)?;
            if let Some(pie) = pie.filter(|_| target.image_relative(objects)) {
                pie.relative(at as u64, value)?;
            }
            put(&mut image.bytes, at, value.to_le_bytes());
            Ok(())
        }
        (SlotKind::ThreadOffset, LinkTarget::WeakUndefined(_)) => Ok(()),
        (SlotKind::ThreadOffset, _) => {
            if let Some(pie) = pie.filter(|pie| pie.is_shared()) {
                let offset = target.tls_offset(image, objects)?;
                // A zero symbol index refers to this library's TLS block.
                return pie.import(at as u64, 0, pie.machine.tls_thread_offset(), offset);
            }
            let offset = target.thread_offset(image, objects)?;
            put(&mut image.bytes, at, offset.to_le_bytes());
            Ok(())
        }
        (SlotKind::DynamicIndex | SlotKind::Module, _) => {
            if image.tls.is_none() {
                return Err("local dynamic TLS requires an executable TLS template".into());
            }
            // A zero symbol index requests this executable's module ID.
            let pie = pie.ok_or("dynamic TLS slots require PIE")?;
            pie.import(at as u64, 0, pie.machine.tls_module(), 0)?;
            if kind == SlotKind::DynamicIndex {
                let offset = target.tls_offset(image, objects)?;
                let adjusted = pie.machine.adjust_tls_dynamic_offset(offset);
                put(&mut image.bytes, at + SLOT_BYTES, adjusted.to_le_bytes());
            }
            Ok(())
        }
    }
}

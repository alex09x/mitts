/*
 * Mitts Link — ELF import, PLT, and symbol version planning
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod exports;

use std::collections::{BTreeMap, HashSet};

use crate::bytes::Result;
use crate::got::{Got, SlotKind};
use crate::image::{put, Image};
use crate::link::LinkTarget;
use crate::object::Object;
use crate::shared::Library;
use crate::symbol_name::{SymbolName, SymbolNames};
pub use exports::Exports;

const PLT_BYTES: usize = 8;
pub const SYM_BYTES: usize = 24;

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Binding {
    Library { library: usize, symbol: usize },
    Export { object: usize, symbol: usize },
    Runtime { object: usize, symbol: usize },
}

impl Binding {
    pub fn kind(self, libraries: &[Library<'_>], objects: &[Object<'_>]) -> u8 {
        match self {
            Self::Library { library, symbol } => libraries[library].exports[symbol].kind,
            Self::Export { object, symbol } | Self::Runtime { object, symbol } => {
                objects[object].symbols[symbol].kind
            }
        }
    }

    fn name<'a>(self, libraries: &[Library<'a>], objects: &[Object<'a>]) -> &'a [u8] {
        match self {
            Self::Library { library, symbol } => libraries[library].exports[symbol].name,
            Self::Export { object, symbol } | Self::Runtime { object, symbol } => {
                objects[object].symbols[symbol].name
            }
        }
    }
}

pub fn resolve(
    libraries: &[Library<'_>],
    hashes: &SymbolNames,
    name: SymbolName<'_>,
) -> Option<Binding> {
    if libraries.is_empty() {
        return None;
    }
    let reference = hashes.reference(name);
    libraries
        .iter()
        .enumerate()
        .find_map(|(library, provider)| {
            provider
                .find_export(reference)
                .map(|symbol| Binding::Library { library, symbol })
        })
}

struct Import {
    binding: Binding,
    weak: bool,
    plt: Option<usize>,
    dynamic_index: u32,
}

#[derive(Default)]
pub struct Imports {
    indices: BTreeMap<Binding, usize>,
    symbols: Vec<Import>,
    plt_count: usize,
    ibt: bool,
    machine: crate::elf::Machine,
    runtime_weak: HashSet<Vec<u8>>,
}

impl Imports {
    pub fn new(ibt: bool) -> Self {
        Self {
            ibt,
            ..Self::default()
        }
    }

    pub fn for_machine(machine: crate::elf::Machine) -> Self {
        Self {
            machine,
            ..Self::default()
        }
    }

    fn plt_stride(&self) -> usize {
        if self.ibt || self.machine != crate::elf::Machine::X86_64 {
            16
        } else {
            PLT_BYTES
        }
    }

    pub fn register(
        &mut self,
        libraries: &[Library<'_>],
        objects: &[Object<'_>],
        binding: Binding,
        weak: bool,
        call: bool,
    ) -> Result<()> {
        let kind = binding.kind(libraries, objects);
        if !matches!(kind, 0..=2 | crate::tls::SYMBOL | 10)
            || call && matches!(kind, 1 | crate::tls::SYMBOL)
        {
            return Err(format!(
                "unsupported import of {}",
                String::from_utf8_lossy(binding.name(libraries, objects))
            ));
        }
        let id = *self.indices.entry(binding).or_insert_with(|| {
            let id = self.symbols.len();
            self.symbols.push(Import {
                binding,
                weak,
                plt: None,
                dynamic_index: 0,
            });
            id
        });
        let import = &mut self.symbols[id];
        import.weak &= weak;
        if weak && matches!(binding, Binding::Runtime { .. }) {
            let name = binding.name(libraries, objects);
            if !self.runtime_weak.contains(name) {
                self.runtime_weak.insert(name.to_vec());
            }
        }
        if call && import.plt.is_none() {
            import.plt = Some(self.plt_count);
            self.plt_count += 1;
        }
        Ok(())
    }

    pub fn has_runtime_weak(&self, name: &[u8]) -> bool {
        self.runtime_weak.contains(name)
    }

    pub fn symbol_index(&self, binding: Binding) -> Result<u32> {
        let id = self
            .indices
            .get(&binding)
            .ok_or("missing planned dynamic symbol")?;
        let index = self.symbols[*id].dynamic_index;
        (index != 0)
            .then_some(index)
            .ok_or("missing dynamic symbol table index".into())
    }

    pub fn plt_size(&self) -> Result<u64> {
        self.plt_count
            .checked_mul(self.plt_stride())
            .map(|size| size as u64)
            .ok_or_else(|| "PLT size overflows".into())
    }

    pub fn plt_address(&self, image: &Image, binding: Binding) -> Result<u64> {
        let id = self
            .indices
            .get(&binding)
            .ok_or("missing planned PLT symbol")?;
        let plt = self.symbols[*id].plt.ok_or("missing planned PLT entry")?;
        let offset = image.plt_offset.ok_or("PLT was not laid out")?;
        Ok(image.base + (offset + plt * self.plt_stride()) as u64)
    }

    pub fn write_plt(&self, image: &mut Image, got: &Got<'_>) -> Result<()> {
        if let Some(offset) = image.plt_offset {
            for import in &self.symbols {
                let Some(index) = import.plt else { continue };
                let at = offset + index * self.plt_stride();
                let slot = got.slot_address(
                    image,
                    SlotKind::Address,
                    LinkTarget::External(import.binding),
                )?;
                if self.machine != crate::elf::Machine::X86_64 {
                    let pc = image.base + at as u64;
                    let bytes = &mut image.bytes[at..at + self.plt_stride()];
                    crate::link::write_indirect_jump(self.machine, bytes, slot, pc)?;
                    continue;
                }
                let mut jump = at;
                if self.ibt {
                    image.bytes[at..at + self.plt_stride()].fill(0x90);
                    put(&mut image.bytes, at, [0xf3, 0x0f, 0x1e, 0xfa]); // ENDBR64
                    jump += 4;
                }
                let next_ip = image.base + jump as u64 + 6;
                let rel = i32::try_from(slot as i64 - next_ip as i64)
                    .map_err(|_| "PLT entry cannot reach the GOT")?;
                // jmp *slot(%rip); nop
                put(&mut image.bytes, jump, [0xff, 0x25]);
                put(&mut image.bytes, jump + 2, rel.to_le_bytes());
                put(&mut image.bytes, jump + 6, [0x66, 0x90]);
            }
        }
        Ok(())
    }

    pub fn tables(
        &mut self,
        libraries: &[Library<'_>],
        objects: &[Object<'_>],
        exports: &Exports,
        soname: Option<&[u8]>,
        runtime_path: Option<&(bool, Vec<u8>)>,
    ) -> Result<DynamicSymbols> {
        let mut tables = DynamicSymbols {
            strings: vec![0],
            symbols: vec![0; SYM_BYTES],
            ..DynamicSymbols::default()
        };
        for library in libraries {
            let soname = tables.string(library.soname)?;
            tables.needed.push(soname);
        }
        tables.soname = soname.map(|name| tables.string(name)).transpose()?;
        if let Some((new_dtags, path)) = runtime_path {
            tables.runtime_path = Some((*new_dtags, tables.string(path)?));
        }
        let mut versions = vec![BTreeMap::<&[u8], RequiredVersion>::new(); libraries.len()];
        let mut next_version = 2;
        let mut symbol_versions = vec![0u16];
        for import in &mut self.symbols {
            if matches!(import.binding, Binding::Export { .. }) {
                continue;
            }
            let name_offset = tables.string(import.binding.name(libraries, objects))?;
            let mut symbol = [0; SYM_BYTES];
            put(&mut symbol, 0, name_offset.to_le_bytes());
            let kind = import.binding.kind(libraries, objects);
            let kind = if kind == 10 { 2 } else { kind };
            let binding = if import.weak { 2 } else { 1 };
            symbol[4] = (binding << 4) | kind;
            import.dynamic_index = u32::try_from(tables.symbols.len() / SYM_BYTES)
                .map_err(|_| "dynamic symbol index overflows")?;
            tables.symbols.extend_from_slice(&symbol);
            let required = match import.binding {
                Binding::Library { library, symbol } => libraries[library].exports[symbol]
                    .version
                    .map(|version| (library, version)),
                _ => None,
            };
            let version_index = if let Some((library, version)) = required {
                let library_versions = &mut versions[library];
                if let Some(required) = library_versions.get(version.name) {
                    required.index
                } else {
                    if next_version >= 0x8000 {
                        return Err("too many imported symbol versions".into());
                    }
                    let index = next_version;
                    next_version += 1;
                    library_versions.insert(
                        version.name,
                        RequiredVersion {
                            index,
                            offset: tables.string(version.name)?,
                            hash: version.hash,
                        },
                    );
                    index
                }
            } else {
                1
            };
            symbol_versions.push(version_index);
        }
        if next_version != 2 {
            tables.versions = symbol_versions;
            tables.write_verneed(&versions);
        }
        tables.first_export = tables.symbols.len() / SYM_BYTES;
        for (index, &(object, symbol)) in exports.targets.iter().enumerate() {
            if let Some(&id) = self.indices.get(&Binding::Export { object, symbol }) {
                self.symbols[id].dynamic_index = u32::try_from(tables.first_export + index)
                    .map_err(|_| "dynamic symbol index overflows")?;
            }
        }
        exports.append(&mut tables, objects)?;
        Ok(tables)
    }
}

#[derive(Clone, Copy)]
struct RequiredVersion {
    index: u16,
    offset: u32,
    hash: u32,
}

#[derive(Default)]
pub struct DynamicSymbols {
    pub strings: Vec<u8>,
    pub symbols: Vec<u8>,
    pub needed: Vec<u32>,
    pub soname: Option<u32>,
    pub runtime_path: Option<(bool, u32)>,
    pub versions: Vec<u16>,
    pub verneed: Vec<u8>,
    pub verneed_count: u32,
    pub first_export: usize,
    pub export_sections: Vec<exports::ExportSection>,
}

impl DynamicSymbols {
    fn string(&mut self, bytes: &[u8]) -> Result<u32> {
        let offset =
            u32::try_from(self.strings.len()).map_err(|_| "dynamic string table overflows")?;
        self.strings.extend_from_slice(bytes);
        self.strings.push(0);
        Ok(offset)
    }

    fn write_verneed(&mut self, versions: &[BTreeMap<&[u8], RequiredVersion>]) {
        let mut providers = versions
            .iter()
            .enumerate()
            .filter(|(_, entries)| !entries.is_empty())
            .peekable();
        while let Some((library, entries)) = providers.next() {
            self.verneed_count += 1;
            let next = if providers.peek().is_some() {
                16 + entries.len() as u32 * 16
            } else {
                0
            };
            self.verneed.extend_from_slice(&1u16.to_le_bytes());
            self.verneed
                .extend_from_slice(&(entries.len() as u16).to_le_bytes());
            self.verneed
                .extend_from_slice(&self.needed[library].to_le_bytes());
            self.verneed.extend_from_slice(&16u32.to_le_bytes());
            self.verneed.extend_from_slice(&next.to_le_bytes());
            for (index, required) in entries.values().enumerate() {
                let next = if index + 1 < entries.len() { 16u32 } else { 0 };
                self.verneed.extend_from_slice(&required.hash.to_le_bytes());
                self.verneed.extend_from_slice(&0u16.to_le_bytes());
                self.verneed
                    .extend_from_slice(&required.index.to_le_bytes());
                self.verneed
                    .extend_from_slice(&required.offset.to_le_bytes());
                self.verneed.extend_from_slice(&next.to_le_bytes());
            }
        }
    }
}

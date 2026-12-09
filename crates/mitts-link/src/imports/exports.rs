/*
 * Mitts Link — Executable symbol exports needed by ELF dependencies
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{BTreeMap, BTreeSet};

use super::{DynamicSymbols, SYM_BYTES};
use crate::bytes::Result;
use crate::image::{put, Image, SectionHeaders};
use crate::input::SymbolRequirements;
use crate::link::LinkTarget;
use crate::object::{Object, ABS};
use crate::options::SharedOptions;
use crate::shared::{Library, RequiredVersion};
use crate::startup::Startup;
use crate::tls;

#[derive(Default)]
pub struct Exports {
    pub targets: BTreeSet<(usize, usize)>,
    protected: BTreeSet<(usize, usize)>,
}

pub struct ExportSection {
    name: Vec<u8>,
    kind: u32,
    flags: u64,
    offset: u64,
    size: u64,
    align: u64,
}

impl ExportSection {
    pub fn add_header(&self, headers: &mut SectionHeaders) {
        headers.add(
            &self.name,
            self.kind,
            self.flags,
            self.offset,
            self.size,
            self.align,
        );
    }
}

impl Exports {
    pub fn select(
        libraries: &[Library<'_>],
        objects: &[Object<'_>],
        requirements: &SymbolRequirements<'_>,
        shared: Option<&SharedOptions>,
    ) -> Result<Self> {
        if libraries.is_empty() && shared.is_none() {
            return Ok(Self::default());
        }
        let hidden: BTreeSet<_> = objects
            .iter()
            .flat_map(|object| &object.symbols)
            .filter(|symbol| symbol.binding != 0 && matches!(symbol.visibility, 1 | 2))
            .map(|symbol| symbol.name)
            .collect();
        if let Some(shared) = shared {
            let protected: BTreeSet<_> = objects
                .iter()
                .flat_map(|object| &object.symbols)
                .filter(|symbol| symbol.binding != 0 && symbol.visibility == 3)
                .map(|symbol| symbol.name)
                .collect();
            if shared.require_version_definitions {
                for name in shared.exports.explicit_exports() {
                    if requirements.definition(name).is_none() {
                        return Err(format!(
                            "undefined version script symbol {}",
                            String::from_utf8_lossy(name)
                        ));
                    }
                }
            }
            let mut exports = Self::default();
            for name in requirements.definition_names() {
                if hidden.contains(name) || !shared.exports.visible(name) {
                    continue;
                }
                let (oid, sid) = requirements.definition(name).expect("defined symbol");
                let symbol = &objects[oid].symbols[sid];
                if symbol.section != ABS {
                    let section = &objects[oid].sections[symbol.section as usize];
                    if !section.allocated() && section.name != b".rustc" {
                        continue;
                    }
                }
                if !matches!(symbol.kind, 0..=2 | tls::SYMBOL) || name.contains(&b'@') {
                    return Err(format!(
                        "unsupported shared library export {}",
                        String::from_utf8_lossy(name)
                    ));
                }
                exports.targets.insert((oid, sid));
                if protected.contains(name) {
                    exports.protected.insert((oid, sid));
                }
            }
            return Ok(exports);
        }
        let default_aliases: BTreeSet<_> = requirements
            .definition_names()
            .filter_map(|name| {
                name.windows(2)
                    .position(|bytes| bytes == b"@@")
                    .map(|at| &name[..at])
            })
            .collect();
        let mut exports = Self::default();
        for library in libraries {
            let references = library
                .undefined
                .iter()
                .map(|reference| (reference.name, reference.version, reference.kind));
            let preemptible = library
                .exports
                .iter()
                .filter(|export| export.preemptible)
                .map(|export| {
                    (
                        export.name,
                        export.version.map(|version| RequiredVersion {
                            library: library.soname,
                            name: version.name,
                        }),
                        export.kind,
                    )
                });
            for (name, requested, kind) in references.chain(preemptible) {
                if hidden.contains(name) {
                    continue;
                }
                // A default executable definition can preempt even a versioned
                // DSO reference. GNU ld also exports definitions used by weak
                // DSO references, when a definition is present.
                if let Some((oid, sid)) = requirements.definition(name) {
                    let symbol = &objects[oid].symbols[sid];
                    if symbol.section != ABS
                        && !objects[oid].sections[symbol.section as usize].allocated()
                    {
                        continue;
                    }
                    if !matches!(symbol.kind, 0..=2 | tls::SYMBOL) {
                        return Err(format!(
                            "unsupported executable export {}",
                            String::from_utf8_lossy(name)
                        ));
                    }
                    if (kind == tls::SYMBOL) != (symbol.kind == tls::SYMBOL) {
                        return Err(format!(
                            "TLS type mismatch for executable export {} required by {}",
                            String::from_utf8_lossy(name),
                            String::from_utf8_lossy(library.soname),
                        ));
                    }
                    exports.targets.insert((oid, sid));
                } else if requested.is_none() && default_aliases.contains(name) {
                    return Err(format!(
                        "versioned executable export {} is unsupported",
                        String::from_utf8_lossy(name)
                    ));
                } else if let Some(version) = requested {
                    let mut qualified = name.to_vec();
                    qualified.push(b'@');
                    let separator = qualified.len();
                    qualified.extend_from_slice(version.name);
                    if requirements.definition(&qualified).is_none() {
                        qualified.insert(separator, b'@');
                    }
                    if requirements.definition(&qualified).is_some() {
                        return Err(format!(
                            "versioned executable export {} requested by {} is unsupported",
                            String::from_utf8_lossy(&qualified),
                            String::from_utf8_lossy(version.library),
                        ));
                    }
                }
            }
        }
        Ok(exports)
    }

    pub fn is_preemptible(&self, object: usize, symbol: usize) -> bool {
        self.targets.contains(&(object, symbol)) && !self.protected.contains(&(object, symbol))
    }

    pub fn append(&self, tables: &mut DynamicSymbols, objects: &[Object<'_>]) -> Result<()> {
        for &(oid, sid) in &self.targets {
            let symbol = &objects[oid].symbols[sid];
            let mut entry = [0; SYM_BYTES];
            put(&mut entry, 0, tables.string(symbol.name)?.to_le_bytes());
            entry[4] = (symbol.binding << 4) | symbol.kind;
            entry[5] = if self.protected.contains(&(oid, sid)) {
                3
            } else {
                symbol.visibility
            };
            put(&mut entry, 16, symbol.size.to_le_bytes());
            tables.symbols.extend_from_slice(&entry);
            if !tables.versions.is_empty() {
                tables.versions.push(1); // VER_NDX_GLOBAL
            }
        }
        Ok(())
    }

    pub fn bind(
        &self,
        tables: &mut DynamicSymbols,
        objects: &[Object<'_>],
        image: &Image,
        has_unwind: bool,
        startup: &Startup,
    ) -> Result<()> {
        let mut sections = BTreeMap::new();
        for (index, &(oid, sid)) in self.targets.iter().enumerate() {
            let symbol = &objects[oid].symbols[sid];
            let target = LinkTarget::Defined(oid, sid);
            let value = if symbol.kind == tls::SYMBOL {
                target.tls_offset(image, objects)?
            } else {
                target.address(image, objects)?
            };
            // The output keeps few sections, so its indices fit in st_shndx.
            let output_section: u16 = if symbol.section == ABS {
                ABS as u16
            } else {
                let section = symbol.section as usize;
                let input = &objects[oid].sections[section];
                let placed =
                    image.sections[oid][section].ok_or("missing dynamic export section")?;
                if symbol
                    .value
                    .checked_add(symbol.size)
                    .is_none_or(|end| end > placed.size)
                {
                    return Err(format!(
                        "dynamic export {} extends beyond its section",
                        String::from_utf8_lossy(symbol.name)
                    ));
                }
                let first_export = 1
                    + usize::from(has_unwind) * 2
                    + startup.emitted_sections()
                    + image.tls.as_ref().map_or(0, tls::Tls::section_count);
                if !input.allocated() && input.name == b".rustc" {
                    first_export as u16
                } else if input.name == b".eh_frame" {
                    if !has_unwind {
                        return Err("missing merged .eh_frame export section".into());
                    }
                    1 // The merged .eh_frame header is emitted first.
                } else if let Some(id) = startup.section_index(input, has_unwind) {
                    id
                } else if input.thread_local() {
                    let tls = image.tls.as_ref().ok_or("missing TLS export section")?;
                    let first = 1 + usize::from(has_unwind) * 2 + startup.emitted_sections();
                    tls.section_index(first, input.kind == crate::object::NOBITS) as u16
                } else if let Some(&id) = sections.get(&(oid, section)) {
                    id
                } else {
                    let id = first_export
                        + usize::from(image.rust_metadata.is_some())
                        + tables.export_sections.len();
                    if id >= 0xff00 {
                        return Err("too many executable export sections".into());
                    }
                    tables.export_sections.push(ExportSection {
                        name: input.name.to_vec(),
                        kind: input.kind,
                        flags: input.flags & 7, // ALLOC, WRITE, EXECINSTR
                        offset: placed.address - image.base,
                        size: placed.size,
                        align: input.align,
                    });
                    sections.insert((oid, section), id as u16);
                    id as u16
                }
            };
            let at = (tables.first_export + index) * SYM_BYTES;
            put(&mut tables.symbols, at + 6, output_section.to_le_bytes());
            put(&mut tables.symbols, at + 8, value.to_le_bytes());
        }
        Ok(())
    }
}

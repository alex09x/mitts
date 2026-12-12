/*
 * Mitts Link — ELF shared-library symbol and version metadata
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod metadata;

use std::collections::BTreeMap;

use crate::bytes::{range, string, u16_at, u32_at, Result};
use crate::symbol_name::{SymbolMap, SymbolNames, SymbolReference};
use metadata::Metadata;

const ELF_MAGIC: &[u8] = b"\x7fELF\x02\x01\x01";
const HIDDEN_VERSION: u16 = 0x8000;

#[derive(Clone, Copy)]
pub struct Version<'a> {
    pub name: &'a [u8],
    pub hash: u32,
}

pub struct Export<'a> {
    pub name: &'a [u8],
    pub kind: u8,
    pub version: Option<Version<'a>>,
    pub preemptible: bool,
    default: bool,
}

pub struct Library<'a> {
    pub soname: &'a [u8],
    pub needed: Vec<&'a [u8]>,
    pub exports: Vec<Export<'a>>,
    by_name: SymbolMap<'a, Vec<usize>>,
    pub undefined: Vec<Undefined<'a>>,
}

pub struct Undefined<'a> {
    pub name: &'a [u8],
    pub kind: u8,
    pub weak: bool,
    pub version: Option<RequiredVersion<'a>>,
}

#[derive(Clone, Copy)]
pub struct RequiredVersion<'a> {
    pub library: &'a [u8],
    pub name: &'a [u8],
}

impl<'a> Library<'a> {
    pub fn is_shared_object(bytes: &[u8]) -> bool {
        bytes.starts_with(ELF_MAGIC) && u16_at(bytes, 16).ok() == Some(3)
    }

    pub fn parse(
        bytes: &'a [u8],
        path: &'a [u8],
        symbols: &SymbolNames,
        machine: crate::elf::Machine,
    ) -> Result<Self> {
        if !Self::is_shared_object(bytes)
            || !machine.matches(&crate::bytes::read::<20>(bytes, 0)?)
            || u32_at(bytes, 20)? != 1
        {
            return Err(format!(
                "expected an ELF64 little-endian {} shared library",
                machine.name()
            ));
        }
        let metadata = Metadata::read(bytes, path)?;
        let definitions = if let Some((table, count)) = metadata.verdef {
            read_versions(table, count, metadata.names)?
        } else {
            BTreeMap::new()
        };
        let requirements = if let Some((table, count)) = metadata.verneed {
            read_required_versions(table, count, metadata.names)?
        } else {
            BTreeMap::new()
        };
        let mut library = Self {
            soname: metadata.soname,
            needed: metadata.needed,
            exports: Vec::new(),
            by_name: SymbolMap::default(),
            undefined: Vec::new(),
        };
        for (id, symbol) in metadata.symbols.iter().enumerate().skip(1) {
            let info = symbol[4];
            if !matches!(info >> 4, 1 | 2 | 10) || !matches!(symbol[5] & 3, 0 | 3) {
                continue;
            }
            let name = string(metadata.names, u32_at(symbol, 0)?)?;
            if name.is_empty() {
                continue;
            }
            let index = metadata
                .versions
                .get(id)
                .copied()
                .map(u16::from_le_bytes)
                .unwrap_or(1);
            let number = index & !HIDDEN_VERSION;
            if number == 0 {
                continue;
            }
            if u16_at(symbol, 6)? == 0 {
                let version = if number > 1 {
                    Some(
                        *requirements
                            .get(&number)
                            .ok_or("undefined symbol has no ELF version requirement")?,
                    )
                } else {
                    None
                };
                library.undefined.push(Undefined {
                    name,
                    kind: info & 15,
                    weak: info >> 4 == 2,
                    version,
                });
                continue;
            }
            let version = if number > 1 {
                Some(
                    *definitions
                        .get(&number)
                        .ok_or("export has no ELF version definition")?,
                )
            } else {
                None
            };
            library
                .by_name
                .entry(symbols.key(name))
                .or_default()
                .push(library.exports.len());
            library.exports.push(Export {
                name,
                kind: info & 15,
                version,
                preemptible: symbol[5] & 3 == 0,
                default: index & HIDDEN_VERSION == 0,
            });
        }
        Ok(library)
    }

    pub fn find_export(&self, reference: SymbolReference<'_>) -> Option<usize> {
        self.by_name
            .get(&reference.name)?
            .iter()
            .copied()
            .find(|&id| {
                let export = &self.exports[id];
                match reference.version {
                    Some(requested) => export
                        .version
                        .is_some_and(|version| version.name == requested),
                    None => export.default,
                }
            })
    }
}

fn read_versions<'a>(
    table: &[u8],
    count: usize,
    names: &'a [u8],
) -> Result<BTreeMap<u16, Version<'a>>> {
    let mut definitions = BTreeMap::new();
    let mut offset = 0;
    for number in 0..count {
        let entry = &table[range(offset, 20, table.len())?];
        let aux = u32_at(entry, 12)? as usize;
        let next = u32_at(entry, 16)? as usize;
        let end = if next == 0 {
            table.len()
        } else {
            range(offset, next, table.len())?.end
        };
        if (next == 0) != (number + 1 == count)
            || u16_at(entry, 0)? != 1
            || u16_at(entry, 6)? == 0
            || aux < 20
            || range(offset, aux, end)?
                .end
                .checked_add(8)
                .is_none_or(|limit| limit > end)
        {
            return Err("invalid ELF version definition".into());
        }
        let name = string(names, u32_at(table, offset + aux)?)?;
        let number = u16_at(entry, 4)?;
        let version = Version {
            name,
            hash: u32_at(entry, 8)?,
        };
        if number == 0 || name.is_empty() || definitions.insert(number, version).is_some() {
            return Err("invalid or repeated ELF version definition".into());
        }
        offset = end;
    }
    Ok(definitions)
}

fn read_required_versions<'a>(
    table: &[u8],
    count: usize,
    names: &'a [u8],
) -> Result<BTreeMap<u16, RequiredVersion<'a>>> {
    let mut result = BTreeMap::new();
    let mut offset = 0;
    for group in 0..count {
        let entry = &table[range(offset, 16, table.len())?];
        let auxiliary = u32_at(entry, 8)? as usize;
        let next = u32_at(entry, 12)? as usize;
        let entries = usize::from(u16_at(entry, 2)?);
        if u16_at(entry, 0)? != 1
            || entries == 0
            || auxiliary < 16
            || (next == 0) != (group + 1 == count)
        {
            return Err("invalid ELF version requirement".into());
        }
        let library = string(names, u32_at(entry, 4)?)?;
        let end = if next == 0 {
            table.len()
        } else {
            range(offset, next, table.len())?.end
        };
        let mut item = range(offset, auxiliary, end)?.end;
        for number in 0..entries {
            let entry = &table[range(item, 16, end)?];
            let index = u16_at(entry, 6)? & !HIDDEN_VERSION;
            let name = string(names, u32_at(entry, 8)?)?;
            let next = u32_at(entry, 12)? as usize;
            if (next == 0) != (number + 1 == entries)
                || (next != 0 && next < 16)
                || index < 2
                || name.is_empty()
                || result
                    .insert(index, RequiredVersion { library, name })
                    .is_some()
            {
                return Err("invalid or repeated ELF version requirement".into());
            }
            item = range(item, next, end)?.end;
        }
        offset = end;
    }
    Ok(result)
}

/*
 * Mitts Link — Mach-O archive selection and symbol resolution
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod archive_selection;
mod common;
mod objc;
mod search;
mod symbols;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use crate::bytes::Result;

use super::archive::{Archive, NotArchive, Source};
use super::dylib;
use super::object::{arm64_slice, label, subsections, Object, Relocation, Symbol, SymbolKind};
use super::options::{Input, Options};
use super::tbd::{self, Library};
use search::locate;

pub(super) struct Inputs {
    pub objects: Vec<Object>,
    pub libraries: Vec<Library>,
    definitions: HashMap<Vec<u8>, (usize, usize)>,
    weak_exports: HashSet<Vec<u8>>,
    input_paths: HashSet<PathBuf>,
    symbol_cache: symbols::Cache,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Target<'a> {
    Section {
        object: usize,
        section: usize,
        offset: u64,
        weak_definition: Option<&'a [u8]>,
    },
    Absolute(u64),
    ImageBase,
    Import {
        library: usize,
        name: &'a [u8],
        weak: bool,
        weak_definition: bool,
    },
}

impl<'a> Target<'a> {
    pub(super) fn weak_name(self) -> Option<&'a [u8]> {
        match self {
            Self::Section {
                weak_definition, ..
            } => weak_definition,
            Self::Import {
                name,
                weak_definition: true,
                ..
            } => Some(name),
            _ => None,
        }
    }

    pub(super) fn branch_stub(self) -> bool {
        matches!(self, Self::Import { .. }) || self.weak_name().is_some()
    }
}

impl Inputs {
    pub(super) fn load(options: &Options) -> Result<Self> {
        let mut inputs = Self {
            objects: Vec::new(),
            libraries: Vec::new(),
            definitions: HashMap::new(),
            weak_exports: HashSet::new(),
            input_paths: HashSet::new(),
            symbol_cache: symbols::Cache::default(),
        };
        let mut archives = Vec::new();
        for item in &options.inputs {
            inputs.load_input(item, options, &mut archives, false)?;
        }
        archive_selection::extract(&mut inputs, archives, options)?;
        common::allocate(&mut inputs)?;
        if options.dead_strip {
            subsections::split_functions(&mut inputs)?;
        }
        if let Some(names) = &options.exports {
            let mut names = names.iter().collect::<Vec<_>>();
            names.sort_unstable();
            for name in names {
                let (oid, sid) = inputs
                    .definitions
                    .get(name)
                    .copied()
                    .filter(|&(object, symbol)| !inputs.objects[object].symbols[symbol].private)
                    .ok_or_else(|| format!("missing Mach-O export {}", label(name)))?;
                let object = &inputs.objects[oid];
                target_defined(oid, object, &object.symbols[sid]).map_err(|error| {
                    format!("cannot export Mach-O symbol {}: {error}", label(name))
                })?;
            }
        }
        for symbol in inputs
            .objects
            .iter_mut()
            .flat_map(|object| &mut object.symbols)
        {
            if symbol.external
                && symbol.weak
                && (!options.exports(&symbol.name)
                    || (!options.dylib
                        && options.exports.is_none()
                        && !inputs
                            .libraries
                            .iter()
                            .any(|library| library.symbols.contains_key(&symbol.name))))
            {
                symbol.private = true;
            }
        }
        inputs.symbol_cache =
            symbols::Cache::new(inputs.objects.iter().map(|object| object.symbols.len()));
        Ok(inputs)
    }

    fn load_input(
        &mut self,
        item: &Input,
        options: &Options,
        archives: &mut Vec<Archive>,
        implicit: bool,
    ) -> Result<()> {
        let path = locate(item, options)?;
        let canonical = path
            .canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if !self.input_paths.insert(canonical) && implicit {
            return Ok(());
        }
        if path.extension().is_some_and(|ext| ext == "tbd") {
            return self.add_library(tbd::load(&path, options.sysroot.as_deref())?);
        }
        let name = path.to_string_lossy();
        let io = |error: std::io::Error| format!("{}: {error}", path.display());
        let file = fs::File::open(&path).map_err(io)?;
        let (mut file, regular) = match Source::archive(file, &path) {
            Ok(Ok(source)) => {
                archives.push(
                    Archive::read(source, &name).map_err(|error| format!("{name}: {error}"))?,
                );
                return Ok(());
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Ok(Err(NotArchive::Regular(file))) => (file, true),
            Ok(Err(NotArchive::Stream(file))) => (file, false),
            Err(error) => return Err(format!("{name}: {error}")),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(io)?;
        drop(file);
        let data = arm64_slice(&bytes).map_err(|error| format!("{name}: {error}"))?;
        if data.starts_with(crate::archive::MAGIC) && regular {
            return Err(format!("{name}: input changed while it was read"));
        } else if data.starts_with(crate::archive::MAGIC) {
            let source = Source::memory(bytes).map_err(|error| format!("{name}: {error}"))?;
            archives
                .push(Archive::read(source, &name).map_err(|error| format!("{name}: {error}"))?);
        } else if dylib::is_dylib(data) {
            let library = dylib::load(data, &path, options.sysroot.as_deref())
                .map_err(|error| format!("{name}: {error}"))?;
            self.add_library(library)?;
        } else if Object::is_macho(data) {
            let object = Object::parse(data, name.to_string())
                .map_err(|error| format!("{name}: {error}"))?;
            self.include(object)?;
        } else {
            return Err(format!(
                "{name}: expected a Mach-O object, archive, dylib or TAPI stub"
            ));
        }
        Ok(())
    }

    fn add_library(&mut self, library: Library) -> Result<()> {
        if self
            .libraries
            .iter()
            .any(|old| old.install_name == library.install_name)
        {
            return Ok(());
        }
        if self.libraries.len() >= 253 {
            return Err("too many Mach-O dylib ordinals".into());
        }
        self.weak_exports.extend(
            library
                .symbols
                .iter()
                .filter(|(_, weak)| **weak)
                .map(|(name, _)| name.clone()),
        );
        self.libraries.push(library);
        Ok(())
    }

    fn include(&mut self, object: Object) -> Result<()> {
        let oid = self.objects.len();
        for (sid, symbol) in object.symbols.iter().enumerate() {
            if !symbol.external || !defines(symbol) {
                continue;
            }
            match self.definitions.get(&symbol.name).copied() {
                Some((previous, at)) => {
                    let prior = self.objects.get(previous).unwrap_or(&object);
                    let old = &prior.symbols[at];
                    let replace = if let Some(replace) = common::replace(old, symbol) {
                        replace
                    } else if !old.weak && !symbol.weak {
                        return Err(format!(
                            "duplicate Mach-O symbol {} in {} and {}",
                            label(&symbol.name),
                            prior.name,
                            object.name
                        ));
                    } else {
                        !symbol.weak
                    };
                    if replace {
                        self.definitions.insert(symbol.name.clone(), (oid, sid));
                    }
                }
                None => {
                    self.definitions.insert(symbol.name.clone(), (oid, sid));
                }
            }
        }
        self.objects.push(object);
        Ok(())
    }

    pub(super) fn entry(&self, name: &[u8]) -> Result<Target<'_>> {
        let (object, symbol) = self
            .definitions
            .get(name)
            .copied()
            .ok_or_else(|| format!("missing Mach-O entry {}", label(name)))?;
        self.symbol(object, symbol)
    }

    pub(super) fn exports(&self) -> impl Iterator<Item = (&[u8], Target<'_>, bool)> {
        self.definitions
            .iter()
            .filter_map(|(name, &(object, symbol))| {
                let symbol = &self.objects[object].symbols[symbol];
                if symbol.private {
                    return None;
                }
                target_defined(object, &self.objects[object], symbol)
                    .ok()
                    .map(|value| (name.as_slice(), value, symbol.weak))
            })
    }

    pub(super) fn overrides_weak(&self, name: &[u8]) -> bool {
        self.weak_exports.contains(name)
    }

    pub(super) fn should_export(&self, options: &Options, name: &[u8], weak: bool) -> bool {
        options.exports(name)
            && (options.dylib || options.exports.is_some() || weak || self.overrides_weak(name))
    }

    pub(super) fn target(&self, oid: usize, relocation: Relocation) -> Result<Target<'_>> {
        if relocation.external {
            self.symbol(oid, relocation.number)
        } else if relocation.number == 0 {
            Ok(Target::Absolute(0))
        } else {
            let section = relocation.number - 1;
            self.objects[oid]
                .sections
                .get(section)
                .ok_or("Mach-O relocation references an invalid section")?;
            Ok(Target::Section {
                object: oid,
                section,
                offset: 0,
                weak_definition: None,
            })
        }
    }

    pub(super) fn unwind_function(&self, oid: usize, relocation: Relocation) -> Result<Target<'_>> {
        if relocation.external {
            let object = &self.objects[oid];
            let symbol = object
                .symbols
                .get(relocation.number)
                .ok_or("Mach-O relocation references an invalid symbol")?;
            if matches!(symbol.kind, SymbolKind::Section(_)) {
                return target_defined(oid, object, symbol);
            }
        }
        self.target(oid, relocation)
    }

    pub(super) fn frame_target(
        &self,
        oid: usize,
        sid: usize,
        relocation: Relocation,
    ) -> Result<Target<'_>> {
        let section = &self.objects[oid].sections[sid];
        if section
            .frames
            .binary_search_by_key(&relocation.offset, |frame| frame.pc)
            .is_ok()
        {
            self.unwind_function(oid, relocation)
        } else {
            self.target(oid, relocation)
        }
    }
}

fn defines(symbol: &Symbol) -> bool {
    symbol.kind.defines()
}

fn target_defined<'a>(object: usize, input: &Object, symbol: &'a Symbol) -> Result<Target<'a>> {
    match symbol.kind {
        SymbolKind::Absolute => Ok(Target::Absolute(symbol.value)),
        SymbolKind::Section(section) => {
            let data = &input.sections[section];
            let offset = symbol
                .value
                .checked_sub(data.address)
                .filter(|&offset| offset <= data.size as u64)
                .ok_or("Mach-O symbol is outside its section")?;
            if data.omitted() {
                return Err("relocation references an omitted Mach-O metadata section".into());
            }
            Ok(Target::Section {
                object,
                section,
                offset,
                weak_definition: (symbol.weak && symbol.external && !symbol.private)
                    .then_some(symbol.name.as_slice()),
            })
        }
        _ => Err(format!("unsupported Mach-O symbol {}", label(&symbol.name))),
    }
}

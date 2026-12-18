/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod elf_targets;
mod reflow;
mod relocate;
mod symbol_motion;
mod symbols;

use crate::bytes::Result;
use crate::gc::{LiveSections, SectionGraph};
use crate::got::{Got, SlotKind};
use crate::image::{Image, PlacementOptions};
use crate::imports::{Binding, Exports, Imports};
use crate::incremental::{self, Layout};
use crate::input::{InputPlan, Inputs};
use crate::object::{Object, Symbol, ABS, EXEC, PREINIT_ARRAY};
use crate::options::SharedOptions;
use crate::pie::Pie;
use crate::startup::Startup;
use crate::unwind::{FrameRelocations, Unwind};
pub use elf_targets::link_target_elf;
pub(crate) use elf_targets::write_indirect_jump;
pub use relocate::relocation_width;
use relocate::Relocations;
pub use symbols::LinkSymbols;

pub(crate) fn elf_relocation_width(machine: crate::elf::Machine, kind: u32) -> Result<usize> {
    match machine {
        crate::elf::Machine::X86_64 => relocation_width(kind),
        _ => elf_targets::relocation_width(machine, kind),
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum LinkTarget<'a> {
    Defined(usize, usize),
    External(Binding),
    WeakUndefined(&'a [u8]),
    Null,
}

impl LinkTarget<'_> {
    pub fn address(self, image: &Image, objects: &[Object<'_>]) -> Result<u64> {
        match self {
            Self::Defined(oid, sid) => address(image, oid, &objects[oid].symbols[sid]),
            Self::External(_) => Err("imported symbol requires a dynamic relocation".into()),
            Self::WeakUndefined(_) | Self::Null => Ok(0),
        }
    }

    pub fn image_relative(self, objects: &[Object<'_>]) -> bool {
        matches!(self, Self::Defined(oid, sid) if objects[oid].symbols[sid].section != ABS)
    }
}

pub fn link<'a>(
    inputs: &'a InputPlan,
    entry: &'a [u8],
    gc_sections: bool,
    interpreter: Option<&[u8]>,
    shared: Option<&SharedOptions>,
    reserve_section_space: bool,
    mut layout: Option<&mut Option<Layout<'a>>>,
) -> Result<Vec<u8>> {
    let dynamic = interpreter.is_some() || shared.is_some();
    let entry = shared.is_none().then_some(entry);
    let mut input = Inputs::select(inputs, entry, dynamic, layout.is_some(), shared.is_some())?;
    let mut bounds = input.define_bounds()?;
    // A frozen layout cannot account for changes to group membership yet.
    if !bounds.is_empty() {
        layout = None;
    }
    let objects = &input.objects;
    let names = &input.names;
    let libraries = &input.libraries;
    let requirements = &input.requirements;
    requirements.check_duplicates()?;
    if shared.is_some()
        && objects
            .iter()
            .flat_map(|object| &object.sections)
            .any(|section| section.allocated() && section.kind == PREINIT_ARRAY)
    {
        return Err("ELF preinitialization arrays require an executable".into());
    }
    let mut startup = Startup::plan(objects, requirements, dynamic)?;
    let exports = Exports::select(
        libraries,
        objects,
        requirements,
        shared,
        inputs.export_dynamic,
    )?;
    let symbols = LinkSymbols::new(objects, libraries, requirements, shared, &exports)
        .bind_weak_at_runtime(dynamic && shared.is_none());
    let start = entry
        .map(|name| find_entry(objects, requirements, name))
        .transpose()?;
    let record_standalone = layout.is_some().then_some(input.standalone.as_slice());
    let mut unwind = Unwind::collect(objects, record_standalone)?;
    let had_unwind = unwind.is_some();
    let live = if gc_sections {
        let mut graph =
            SectionGraph::new(objects, start.map(|(object, _, section)| (object, section)));
        startup.add_roots(&mut graph, objects);
        bounds.connect(&mut graph);
        if reserve_section_space && layout.is_some() {
            graph.record_fde_bounds();
        }
        if let Some(unwind) = &mut unwind {
            unwind.add_gc_edges(&mut graph, &symbols)?;
        }
        for &(object, symbol) in &exports.targets {
            let section = objects[object].symbols[symbol].section;
            if section != ABS && objects[object].sections[section as usize].allocated() {
                graph.root_export(object, symbol, section as usize);
            }
        }
        let live = graph.reachable(&symbols);
        unwind = unwind.and_then(|frames| frames.retain_live(&live));
        Some(live)
    } else {
        None
    };
    let mut got = Got::default();
    let mut imports = Imports::new(startup.notes.ibt());
    let mut relative = 0;
    let mut relocation_work = live.as_ref().map_or(0, LiveSections::relocation_count);
    // A dynamic executable's weak references may become runtime imports even
    // without a linked library, so every dynamic call is checked for one.
    let direct_imports = dynamic;
    for (oid, object) in objects.iter().enumerate() {
        for table in object.relocations.tables() {
            let Some(section) =
                relocation_section(live.as_ref(), unwind.as_ref(), oid, object, table.section)
            else {
                continue;
            };
            // Unwind records have separate liveness checks.
            let count_work = live.is_none() && matches!(section, RelocationSection::Complete);
            for relocation in table.iter() {
                if count_work && relocation.kind != 0 {
                    relocation_work += 1;
                }
                let got_slot = SlotKind::for_relocation(relocation.kind);
                let direct_import = direct_imports && relocation.kind == 4;
                if !(got_slot.is_some() || (dynamic && relocation.kind == 1) || direct_import)
                    || !section.keeps(relocation.offset)
                {
                    continue;
                }
                let target = symbols
                    .target_for(oid, relocation.symbol, relocation.kind, relocation.section)
                    .map_err(|e| format!("{}: {e}", names[oid]))?;
                if let LinkTarget::External(binding) = target {
                    let weak = object.symbols[relocation.symbol].binding == 2;
                    imports
                        .register(libraries, objects, binding, weak, direct_import)
                        .map_err(|e| format!("{}: {e}", names[oid]))?;
                    if let Some(kind) = got_slot.or(direct_import.then_some(SlotKind::Address)) {
                        got.reserve(kind, target, oid);
                    } else {
                        relative += 1;
                    }
                } else if let Some(kind) = got_slot {
                    got.reserve(kind, target, oid);
                } else if relocation.kind == 1 && target.image_relative(objects) {
                    relative += 1;
                }
            }
        }
    }
    let mut pie = dynamic
        .then(|| {
            let relocations = relative + got.loader_relocation_count(objects, shared.is_some());
            let soname = shared.and_then(|shared| shared.soname.as_deref());
            let tables = imports.tables(
                libraries,
                objects,
                &exports,
                soname,
                inputs.runtime_path.as_ref(),
            )?;
            Pie::new(
                interpreter,
                relocations,
                tables,
                startup.tag_count(),
                shared.is_some() && got.needs_static_tls(),
                crate::elf::Machine::X86_64,
            )
        })
        .transpose()?;
    let mut image = Image::place(
        objects,
        unwind.as_mut(),
        PlacementOptions {
            bounds: Some(&bounds),
            live: live.as_ref(),
            record_standalone,
            reserve_standalone: (reserve_section_space && bounds.is_empty())
                .then_some(input.standalone.as_slice()),
            ..PlacementOptions::default()
        },
        got.size()?,
        imports.plt_size()?,
        pie.as_mut(),
        &mut startup,
    )?;
    if let Some(pie) = &mut pie {
        pie.bind_exports(&exports, objects, &image, unwind.is_some(), &startup)?;
        pie.set_startup_tags(startup.tags(&image, objects)?)?;
    }
    got.write(&mut image, objects, names, &imports, pie.as_mut())?;
    imports.write_plt(&mut image, &got)?;
    let entry_address = start
        .map(|(object, symbol, _)| address(&image, object, &objects[object].symbols[symbol]))
        .transpose()?
        .unwrap_or(0);
    let relocations = Relocations {
        symbols: &symbols,
        got: &got,
        imports: &imports,
        names,
        live: live.as_ref(),
        unwind: unwind.as_ref(),
        workload: relocation_work,
    };
    relocations.apply(&mut image, pie.as_mut())?;
    if let Some(layout) = layout.as_deref_mut() {
        let reflow_references = relocations.reflow_references(&image, &input.standalone);
        let dead_sections = live
            .as_ref()
            .filter(|_| reserve_section_space)
            .and_then(|live| incremental::collect_dead_sections(inputs, &input, live))
            .unwrap_or_default();
        let names = input.protected_names.take();
        let strict_symbols = startup
            .function_symbols()
            .chain(start.map(|(object, symbol, _)| (object, symbol)));
        if let Some((patches, window)) = incremental::collect(
            inputs,
            &input,
            &image,
            &exports,
            incremental::Recording {
                had_unwind,
                unwind: unwind.as_ref(),
                reflow_references,
                dead_sections: &dead_sections,
            },
            strict_symbols,
        ) {
            let motions = if reserve_section_space && window.is_none() {
                relocations
                    .capture_symbol_motion(
                        &image,
                        &input.standalone,
                        &patches,
                        pie.is_some(),
                        startup
                            .function_symbols()
                            .chain(start.map(|(object, symbol, _)| (object, symbol)))
                            .chain(exports.targets.iter().copied()),
                    )
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let protected_suffixes = names.and_then(|mut names| {
                if let Some((object, symbol, _)) = start {
                    names.observe(objects[object].symbols[symbol].name);
                }
                if let Some(shared) = shared {
                    for name in shared.exports.explicit_names() {
                        names.observe(name);
                    }
                }
                for &(oid, sid) in &exports.targets {
                    let symbol = &objects[oid].symbols[sid];
                    names.observe(symbol.name);
                    let section = symbol.section;
                    if let Some(section) = objects[oid].sections.get(section as usize) {
                        names.observe(section.name);
                    }
                }
                names.finish()
            });
            let mut standalone = Vec::new();
            if protected_suffixes.is_some()
                && standalone.try_reserve_exact(inputs.files.len()).is_ok()
            {
                standalone.resize_with(inputs.files.len(), || None);
                for (object, file) in input.objects.into_iter().zip(input.standalone) {
                    let Some(file) = file else { continue };
                    // The proof needs the original COMDAT groups and sections.
                    if inputs.files[file].snapshot().is_some()
                        && object.sections.iter().all(|section| !section.discarded)
                    {
                        standalone[file] = Some(object);
                    }
                }
            }
            *layout = Some(Layout {
                patches,
                protected_suffixes,
                standalone,
                dead_sections,
                window,
                motions,
            });
        } else {
            *layout = None;
        }
    }
    let image = image.finish(entry_address, unwind.as_ref(), pie.as_mut(), &startup)?;
    if let Some(layout) = layout.and_then(Option::as_mut) {
        if symbol_motion::bind_symbol_writes(&mut layout.motions, pie.as_ref()).is_none() {
            layout.motions.clear();
        }
    }
    Ok(image)
}

fn find_entry(
    objects: &[Object<'_>],
    requirements: &crate::input::SymbolRequirements<'_>,
    name: &[u8],
) -> Result<(usize, usize, usize)> {
    let (object, index) = requirements
        .definition(name)
        .ok_or_else(|| format!("missing entry symbol {}", label(name)))?;
    let symbol = &objects[object].symbols[index];
    let section = symbol.section as usize;
    objects[object]
        .sections
        .get(section)
        .filter(|s| s.allocated() && s.flags & EXEC != 0 && symbol.value < s.size)
        .ok_or_else(|| format!("entry {} is outside executable code", label(name)))?;
    Ok((object, index, section))
}

#[derive(Clone, Copy)]
enum RelocationSection<'a> {
    Complete,
    Frame(FrameRelocations<'a>),
}

impl RelocationSection<'_> {
    fn keeps(self, offset: u64) -> bool {
        match self {
            Self::Complete => true,
            Self::Frame(frame) => frame.keeps(offset),
        }
    }
}

fn relocation_section<'a>(
    live: Option<&LiveSections>,
    unwind: Option<&'a Unwind>,
    oid: usize,
    object: &Object<'_>,
    section: usize,
) -> Option<RelocationSection<'a>> {
    let input = &object.sections[section];
    if input.discarded {
        return None;
    }
    if input.name == b".eh_frame" {
        return unwind?
            .relocations_for(oid, section)
            .map(RelocationSection::Frame);
    }
    live.is_none_or(|live| live.contains(oid, section))
        .then_some(RelocationSection::Complete)
}

fn address(image: &Image, oid: usize, s: &Symbol<'_>) -> Result<u64> {
    if s.section == ABS {
        return Ok(s.value);
    }
    let section = s.section as usize;
    let position = image.sections[oid][section]
        .ok_or_else(|| format!("symbol {} is outside the load image", label(s.name)))?;
    if s.value > position.size {
        return Err(format!(
            "symbol {} is outside its input section",
            label(s.name)
        ));
    }
    Ok(position.address + s.value)
}

fn label(name: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(name)
}

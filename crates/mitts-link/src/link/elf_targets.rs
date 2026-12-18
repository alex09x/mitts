/*
 * Mitts Build — Linux ELF linking for RISC-V and AArch64
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod aarch64;
mod addresses;
mod riscv;

use crate::bytes::Result;
use crate::elf::Machine;
use crate::gc::{LiveSections, SectionGraph};
use crate::image::{Image, PlacementOptions};
use crate::imports::Exports;
use crate::input::Inputs;
use crate::object::{Object, Relocation, ABS, PREINIT_ARRAY};
use crate::options::Options;
use crate::pie::Pie;
use crate::startup::Startup;
use crate::unwind::Unwind;

use super::{address, find_entry, relocation_section, LinkSymbols};
use addresses::{place, Relocator, Targets};
use riscv::alignment::Alignment;

pub fn link_target_elf(options: &Options) -> Result<Vec<u8>> {
    let plan = &options.inputs;
    let shared = options.shared.as_deref();
    let entry = shared.is_none().then_some(options.entry.as_bytes());
    let interpreter = options.interpreter.as_deref();
    let dynamic = interpreter.is_some() || shared.is_some();
    let input = Inputs::select(plan, entry, dynamic, false, shared.is_some())?;
    input.requirements.check_duplicates()?;
    let alignment = if plan.machine == Machine::RiscV64 {
        Alignment::plan(&input.objects, &input.names)?
    } else {
        Alignment::default()
    };
    let mut input = input;
    alignment.install(&mut input.objects)?;
    let mut bounds = input.define_bounds()?;
    let objects = &input.objects;
    let start = entry
        .map(|name| find_entry(objects, &input.requirements, name))
        .transpose()?;
    if shared.is_some()
        && objects
            .iter()
            .flat_map(|object| &object.sections)
            .any(|section| section.allocated() && section.kind == PREINIT_ARRAY)
    {
        return Err("ELF preinitialization arrays require an executable".into());
    }
    let header = objects.iter().zip(&input.names).try_fold(
        objects.first().ok_or("no selected ELF objects")?.header,
        |header, (object, name)| {
            header
                .merge_flags(object.header)
                .map_err(|error| format!("{name}: {error}"))
        },
    )?;
    let libraries = &input.libraries;
    let exports = Exports::select(
        libraries,
        objects,
        &input.requirements,
        shared,
        plan.export_dynamic,
    )?;
    let symbols = LinkSymbols::new(objects, libraries, &input.requirements, shared, &exports)
        .bind_weak_at_runtime(dynamic && shared.is_none());
    let mut startup = Startup::plan(objects, &input.requirements, dynamic)?;
    let mut unwind = Unwind::collect(objects, None)?;
    let live = if options.gc_sections {
        let mut graph = SectionGraph::new(objects, start.map(|(oid, _, section)| (oid, section)));
        startup.add_roots(&mut graph, objects);
        bounds.connect(&mut graph);
        if let Some(frames) = unwind.as_mut() {
            frames.add_gc_edges(&mut graph, &symbols)?;
        }
        for &(object, sid) in &exports.targets {
            let section = objects[object].symbols[sid].section;
            if section != ABS && objects[object].sections[section as usize].allocated() {
                graph.root_export(object, sid, section as usize);
            }
        }
        let live = graph.reachable(&symbols);
        unwind = unwind.and_then(|frames| frames.retain_live(&live));
        Some(live)
    } else {
        None
    };
    let mut targets = Targets::new(plan.machine, dynamic, shared.is_some());
    for (object, relocation) in relocations(objects, live.as_ref(), unwind.as_ref()) {
        targets
            .reserve(&symbols, libraries, object, &relocation)
            .map_err(|error| format!("{}: {error}", input.names[object]))?;
    }
    let mut pie = dynamic
        .then(|| {
            let count = targets.loader_writes
                + targets
                    .got
                    .loader_relocation_count(objects, shared.is_some());
            let soname = shared.and_then(|shared| shared.soname.as_deref());
            let tables = targets.imports.tables(
                libraries,
                objects,
                &exports,
                soname,
                plan.runtime_path.as_ref(),
            )?;
            Pie::new(
                interpreter,
                count,
                tables,
                startup.tag_count(),
                shared.is_some() && targets.got.needs_static_tls(),
                plan.machine,
            )
        })
        .transpose()?;
    let mut image = Image::place(
        objects,
        unwind.as_mut(),
        PlacementOptions {
            bounds: Some(&bounds),
            header,
            live: live.as_ref(),
            fix_a53_843419: options.fix_a53_843419,
            ..PlacementOptions::default()
        },
        targets.got.size()?,
        targets.imports.plt_size()?,
        pie.as_mut(),
        &mut startup,
    )?;
    if let Some(pie) = &mut pie {
        pie.bind_exports(&exports, objects, &image, unwind.is_some(), &startup)?;
        pie.set_startup_tags(startup.tags(&image, objects)?)?;
    }
    targets.got.write(
        &mut image,
        objects,
        &input.names,
        &targets.imports,
        pie.as_mut(),
    )?;
    targets.imports.write_plt(&mut image, &targets.got)?;
    let entry_address = start
        .map(|(oid, sid, _)| address(&image, oid, &objects[oid].symbols[sid]))
        .transpose()?
        .unwrap_or(0);
    let relocate = Relocator {
        symbols: &symbols,
        targets: &targets,
        alignment: &alignment,
    };
    if dynamic && plan.machine == Machine::RiscV64 {
        riscv::arithmetic::validate(
            &relocate,
            || relocations(objects, live.as_ref(), unwind.as_ref()),
            &input.names,
        )?;
    }
    let mut high_parts = riscv::HighParts::default();
    if plan.machine == Machine::RiscV64 {
        for (object, rela) in relocations(objects, live.as_ref(), unwind.as_ref())
            .filter(|(_, rela)| riscv::is_paired_high(rela.kind))
        {
            let rela = Relocation {
                offset: alignment.offset(object, &rela)?,
                ..rela
            };
            let target = relocate.value(&image, object, &rela)?;
            let position =
                image.sections[object][rela.section].ok_or("missing relocation section")?;
            high_parts.insert(object, &rela, target - place(position.address, &rela)?)?;
        }
    }
    for (object, rela) in relocations(objects, live.as_ref(), unwind.as_ref()) {
        if plan.machine.is_relocation_hint(rela.kind)
            || (plan.machine == Machine::RiscV64 && rela.kind == riscv::ALIGN)
        {
            continue;
        }
        let rela = Relocation {
            offset: alignment.offset(object, &rela)?,
            ..rela
        };
        relocate
            .apply(&mut image, pie.as_mut(), &high_parts, object, &rela)
            .map_err(|error| {
                format!(
                    "{}: {} relocation {} at {:#x}: {error}",
                    input.names[object],
                    plan.machine.name(),
                    rela.kind,
                    rela.offset
                )
            })?;
    }
    image.finish(entry_address, unwind.as_ref(), pie.as_mut(), &startup)
}

fn relocations<'a>(
    objects: &'a [Object<'a>],
    live: Option<&'a LiveSections>,
    unwind: Option<&'a Unwind>,
) -> impl Iterator<Item = (usize, Relocation)> + 'a {
    objects.iter().enumerate().flat_map(move |(oid, object)| {
        object
            .relocations
            .tables()
            .iter()
            .filter_map(move |table| {
                let section = relocation_section(live, unwind, oid, object, table.section)?;
                Some((table, section))
            })
            .flat_map(move |(table, section)| {
                table
                    .iter()
                    .filter(move |rela| section.keeps(rela.offset))
                    .map(move |rela| (oid, rela))
            })
    })
}

pub(super) fn relocation_width(machine: Machine, kind: u32) -> Result<usize> {
    match machine {
        Machine::RiscV64 => riscv::width(kind),
        Machine::AArch64 => aarch64::width(kind),
        Machine::X86_64 => unreachable!(),
    }
}

pub(crate) fn write_indirect_jump(
    machine: Machine,
    bytes: &mut [u8],
    slot: u64,
    pc: u64,
) -> Result<()> {
    match machine {
        Machine::RiscV64 => riscv::indirect_jump(bytes, slot, pc),
        Machine::AArch64 => aarch64::indirect_jump(bytes, slot, pc),
        Machine::X86_64 => unreachable!(),
    }
}

fn signed(value: i128, bits: u32) -> Result<u32> {
    let limit = 1i128 << (bits - 1);
    if !(-limit..limit).contains(&value) {
        return Err(format!(
            "value {value:#x} overflows a signed {bits}-bit relocation"
        ));
    }
    Ok((value as u32) & (u32::MAX >> (32 - bits)))
}

fn field(instruction: &mut [u8], mask: u32, value: u32) -> Result<()> {
    let old = crate::bytes::u32_at(instruction, 0)?;
    instruction.copy_from_slice(&((old & !mask) | (value & mask)).to_le_bytes());
    Ok(())
}

fn integer(bytes: &mut [u8], value: i128, allow_unsigned: bool) -> Result<()> {
    let bits = bytes.len() * 8;
    let min = -(1i128 << (bits - 1));
    let end = 1i128 << if allow_unsigned { bits } else { bits - 1 };
    if !(min..end).contains(&value) {
        return Err(format!(
            "value {value:#x} overflows a {bits}-bit relocation"
        ));
    }
    bytes.copy_from_slice(&value.to_le_bytes()[..bits / 8]);
    Ok(())
}

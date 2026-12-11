/*
 * Mitts Build — freestanding Linux ELF linking for RISC-V and AArch64
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod aarch64;
mod riscv;

use crate::bytes::{index, range, Result};
use crate::elf::Machine;
use crate::gc::{LiveSections, SectionGraph};
use crate::got::{Got, SlotKind};
use crate::image::{Image, PlacementOptions};
use crate::imports::{Exports, Imports};
use crate::input::{InputPlan, Inputs};
use crate::object::{Object, Relocation};
use crate::startup::Startup;
use crate::unwind::Unwind;

use super::{address, find_entry, relocation_section, LinkSymbols, LinkTarget};
use riscv::alignment::Alignment;

pub fn link_static(plan: &InputPlan, entry: &[u8], gc_sections: bool) -> Result<Vec<u8>> {
    let input = Inputs::select(plan, Some(entry), false, false, false)?;
    input.requirements.check_duplicates()?;
    let alignment = if plan.machine == Machine::RiscV64 {
        Alignment::plan(&input.objects, &input.names)?
    } else {
        Alignment::default()
    };
    let mut input = input;
    alignment.install(&mut input.objects)?;
    let objects = &input.objects;
    let (oid, sid, section) = find_entry(objects, &input.requirements, entry)?;
    let header = objects.iter().zip(&input.names).try_fold(
        objects[oid].header,
        |header, (object, name)| {
            header
                .merge_flags(object.header)
                .map_err(|error| format!("{name}: {error}"))
        },
    )?;
    let exports = Exports::select(&[], objects, &input.requirements, None)?;
    let symbols = LinkSymbols::new(objects, &[], &input.requirements, None, &exports);
    for (object, name) in objects.iter().zip(&input.names) {
        for section in object.sections.iter().filter(|section| section.allocated()) {
            if section.name == b".note.gnu.property" && section.size != 0 {
                return Err(format!(
                    "{name}: {} is unsupported in freestanding {} ELF",
                    super::label(section.name),
                    plan.machine.name()
                ));
            }
        }
    }
    let mut startup = Startup::plan(objects, &input.requirements, false)?;
    let mut unwind = Unwind::collect(objects, None)?;
    let live = if gc_sections {
        let mut graph = SectionGraph::new(objects, Some((oid, section)));
        startup.add_roots(&mut graph, objects);
        if let Some(frames) = unwind.as_mut() {
            frames.add_gc_edges(&mut graph, &symbols)?;
        }
        let live = graph.reachable(&symbols);
        unwind = unwind.and_then(|frames| frames.retain_live(&live));
        Some(live)
    } else {
        None
    };
    let mut got = Got::default();
    for (object, relocation) in relocations(objects, live.as_ref(), unwind.as_ref()) {
        if uses_got(plan.machine, relocation.kind) {
            let target = symbols
                .static_target(object, relocation.symbol)
                .map_err(|error| format!("{}: {error}", input.names[object]))?;
            got.reserve(SlotKind::Address, target, object);
        }
    }
    let mut image = Image::place(
        objects,
        unwind.as_mut(),
        PlacementOptions {
            header,
            live: live.as_ref(),
            ..PlacementOptions::default()
        },
        got.size()?,
        0,
        None,
        &mut startup,
    )?;
    got.write(
        &mut image,
        objects,
        &input.names,
        &Imports::new(false),
        None,
    )?;
    let entry_address = address(&image, oid, &objects[oid].symbols[sid])?;
    let mut high_parts = riscv::HighParts::default();
    if plan.machine == Machine::RiscV64 {
        for (object, rela) in relocations(objects, live.as_ref(), unwind.as_ref())
            .filter(|(_, rela)| riscv::is_paired_high(rela.kind))
        {
            let rela = Relocation {
                offset: alignment.offset(object, &rela)?,
                ..rela
            };
            let target = value_for(&image, &symbols, &got, &alignment, object, &rela)?;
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
        relocate(
            &mut image,
            &symbols,
            &got,
            &high_parts,
            &alignment,
            object,
            &rela,
        )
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
    image.finish(entry_address, unwind.as_ref(), None, &startup)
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

fn relocate(
    image: &mut Image,
    symbols: &LinkSymbols<'_, '_>,
    got: &Got<'_>,
    high_parts: &riscv::HighParts,
    alignment: &Alignment,
    object: usize,
    rela: &Relocation,
) -> Result<()> {
    let machine = symbols.objects[object].header.machine;
    let position = image.sections[object][rela.section].ok_or("missing relocation section")?;
    let pc = place(position.address, rela)?;
    let start = index(rela.offset)?;
    let width = relocation_width(machine, rela.kind)?;
    range(start, width, index(position.size)?)?;
    let file_start = position
        .offset
        .and_then(|offset| offset.checked_add(start))
        .ok_or("relocation in a section without file bytes")?;
    let target = if machine == Machine::RiscV64 && riscv::is_paired_low(rela.kind) {
        high_parts.for_low(object, &symbols.objects[object].symbols[rela.symbol], rela)?
    } else {
        value_for(image, symbols, got, alignment, object, rela)?
    };
    let dest = range(file_start, width, image.bytes.len())?;
    match machine {
        Machine::RiscV64 => riscv::apply(rela.kind, &mut image.bytes[dest], target, pc),
        Machine::AArch64 => aarch64::apply(rela.kind, &mut image.bytes[dest], target, pc),
        Machine::X86_64 => unreachable!(),
    }
}

fn place(section_address: u64, rela: &Relocation) -> Result<i128> {
    section_address
        .checked_add(rela.offset)
        .map(i128::from)
        .ok_or_else(|| "relocation place overflows".into())
}

fn value_for(
    image: &Image,
    symbols: &LinkSymbols<'_, '_>,
    got: &Got<'_>,
    alignment: &Alignment,
    object: usize,
    rela: &Relocation,
) -> Result<i128> {
    let target = symbols.static_target(object, rela.symbol)?;
    let objects: &[Object<'_>] = symbols.objects;
    if uses_got(objects[object].header.machine, rela.kind) {
        let slot = got.slot_address(image, SlotKind::Address, target)?;
        return Ok(i128::from(slot) + i128::from(rela.addend));
    }
    let value = i128::from(target.address(image, objects)?);
    let addend = match target {
        LinkTarget::Defined(object, sid) => {
            alignment.addend(object, sid, &objects[object].symbols[sid], rela.addend)?
        }
        _ => i128::from(rela.addend),
    };
    Ok(value + addend)
}

fn uses_got(machine: Machine, kind: u32) -> bool {
    match machine {
        Machine::RiscV64 => kind == riscv::GOT_HI20,
        Machine::AArch64 => aarch64::uses_got(kind),
        Machine::X86_64 => false,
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

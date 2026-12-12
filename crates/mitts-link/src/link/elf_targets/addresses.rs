/*
 * Mitts Build — address resolution for RISC-V and AArch64 ELF
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, range, Result};
use crate::elf::Machine;
use crate::got::{Got, SlotKind};
use crate::image::Image;
use crate::imports::Imports;
use crate::link::{LinkSymbols, LinkTarget};
use crate::object::Relocation;
use crate::pie::Pie;
use crate::shared::Library;

use super::{aarch64, relocation_width, riscv, Alignment};

pub(super) struct Targets<'a> {
    pub got: Got<'a>,
    pub imports: Imports,
    pub loader_writes: usize,
    machine: Machine,
    pie: bool,
    shared: bool,
}

impl<'a> Targets<'a> {
    pub fn new(machine: Machine, pie: bool, shared: bool) -> Self {
        Self {
            got: Got::default(),
            imports: Imports::for_machine(machine),
            loader_writes: 0,
            machine,
            pie,
            shared,
        }
    }

    pub fn reserve(
        &mut self,
        symbols: &LinkSymbols<'a, '_>,
        libraries: &[Library<'a>],
        oid: usize,
        rela: &Relocation,
    ) -> Result<()> {
        let got = got_slot(self.machine, rela.kind);
        let call = self.pie && is_call(self.machine, rela.kind);
        let pointer = self.pie && rela.kind == self.machine.absolute_64();
        if !(got.is_some() || call || pointer) {
            return Ok(());
        }
        let target = self.symbol(symbols, oid, rela)?;
        if let LinkTarget::External(binding) = target {
            let weak = symbols.objects[oid].symbols[rela.symbol].binding == 2;
            self.imports
                .register(libraries, symbols.objects, binding, weak, call)?;
            if call {
                self.got.reserve(SlotKind::Address, target, oid);
            }
        }
        if let Some(kind) = got {
            self.got.reserve(kind, target, oid);
        } else if pointer
            && (matches!(target, LinkTarget::External(_)) || target.image_relative(symbols.objects))
        {
            self.loader_writes += 1;
        }
        Ok(())
    }

    pub(super) fn symbol(
        &self,
        symbols: &LinkSymbols<'a, '_>,
        object: usize,
        rela: &Relocation,
    ) -> Result<LinkTarget<'a>> {
        let slot = got_slot(self.machine, rela.kind);
        if self.shared && is_local_tls(self.machine, rela.kind) {
            return Err("local-exec TLS relocation is not valid in a shared library".into());
        }
        let needs_tls = slot.is_some_and(|kind| kind != SlotKind::Address)
            || is_local_tls(self.machine, rela.kind);
        let runtime = self.pie
            && (slot.is_some()
                || is_call(self.machine, rela.kind)
                || rela.kind == self.machine.absolute_64());
        symbols.elf_target(object, rela.symbol, runtime, needs_tls)
    }
}

pub(super) struct Relocator<'r, 'o, 'a> {
    pub symbols: &'r LinkSymbols<'a, 'o>,
    pub targets: &'r Targets<'a>,
    pub alignment: &'r Alignment,
}

impl Relocator<'_, '_, '_> {
    pub fn value(&self, image: &Image, object: usize, rela: &Relocation) -> Result<i128> {
        if self.targets.machine == Machine::RiscV64
            && riscv::refers_to_global_pointer(
                rela.kind,
                &self.symbols.objects[object].symbols[rela.symbol],
            )
            && self.symbols.definition(object, rela.symbol).is_none()
        {
            let gp = riscv::global_pointer(image, self.symbols.objects)?;
            return Ok(i128::from(gp) + i128::from(rela.addend));
        }
        let target = self.targets.symbol(self.symbols, object, rela)?;
        if is_local_tls(self.targets.machine, rela.kind) {
            let offset = target.tls_offset(image, self.symbols.objects)?;
            let offset = if self.targets.machine == Machine::AArch64 {
                image
                    .tls
                    .as_ref()
                    .ok_or("missing executable TLS template")?
                    .aarch64_thread_offset(offset)?
            } else {
                offset
            };
            return Ok(i128::from(offset) + i128::from(rela.addend));
        }
        if let Some(kind) = got_slot(self.targets.machine, rela.kind) {
            let slot = self.targets.got.slot_address(image, kind, target)?;
            return Ok(i128::from(slot) + i128::from(rela.addend));
        }
        if let LinkTarget::External(binding) = target {
            if is_call(self.targets.machine, rela.kind) {
                let entry = self.targets.imports.plt_address(image, binding)?;
                return Ok(i128::from(entry) + i128::from(rela.addend));
            }
        }
        if self.targets.pie
            && is_direct_relative(self.targets.machine, rela.kind)
            && !target.image_relative(self.symbols.objects)
        {
            return Err(
                "PIE PC-relative relocation requires an image symbol or imported call".into(),
            );
        }
        self.address(image, target, rela.addend)
    }

    fn address(&self, image: &Image, target: LinkTarget<'_>, addend: i64) -> Result<i128> {
        let objects = self.symbols.objects;
        let value = i128::from(target.address(image, objects)?);
        let addend = match target {
            LinkTarget::Defined(object, sid) => {
                self.alignment
                    .addend(object, sid, &objects[object].symbols[sid], addend)?
            }
            _ => i128::from(addend),
        };
        Ok(value + addend)
    }

    pub fn apply(
        &self,
        image: &mut Image,
        pie: Option<&mut Pie<'_>>,
        high_parts: &riscv::HighParts,
        object: usize,
        rela: &Relocation,
    ) -> Result<()> {
        let machine = self.targets.machine;
        let position = image.sections[object][rela.section].ok_or("missing relocation section")?;
        let pc = place(position.address, rela)?;
        let start = index(rela.offset)?;
        let width = relocation_width(machine, rela.kind)?;
        range(start, width, index(position.size)?)?;
        let file_start = position
            .offset
            .and_then(|offset| offset.checked_add(start))
            .ok_or("relocation in a section without file bytes")?;
        let dest = range(file_start, width, image.bytes.len())?;
        if machine == Machine::AArch64 && rela.kind == aarch64::TLSDESC_CALL {
            return aarch64::check_tls_call(&image.bytes[dest]);
        }
        if machine == Machine::RiscV64 && rela.kind == riscv::TPREL_ADD {
            return riscv::check_tprel_add(&image.bytes[dest]);
        }
        if let Some(pie) = pie {
            if rela.kind == machine.absolute_64() {
                let target = self.targets.symbol(self.symbols, object, rela)?;
                if matches!(target, LinkTarget::External(_))
                    || target.image_relative(self.symbols.objects)
                {
                    if !image.loader_writable(file_start, width) {
                        return Err("PIE loader relocation requires a writable pointer".into());
                    }
                    return match target {
                        LinkTarget::External(binding) => {
                            let symbol = self.targets.imports.symbol_index(binding)?;
                            pie.import(pc as u64, symbol, machine.absolute_64(), rela.addend as u64)
                        }
                        _ => {
                            let value = self.address(image, target, rela.addend)?;
                            let value =
                                u64::try_from(value).map_err(|_| "PIE pointer overflows")?;
                            pie.relative(pc as u64, value)
                        }
                    };
                }
            }
            if is_narrow_absolute(machine, rela.kind)
                && self
                    .targets
                    .symbol(self.symbols, object, rela)?
                    .image_relative(self.symbols.objects)
            {
                return Err("PIE cannot use a narrow absolute address of an image symbol".into());
            }
            pie.fixed_write(pc as u64, width);
        }
        let value = if machine == Machine::RiscV64 && riscv::is_paired_low(rela.kind) {
            high_parts.for_low(
                object,
                &self.symbols.objects[object].symbols[rela.symbol],
                rela,
            )?
        } else {
            self.value(image, object, rela)?
        };
        match machine {
            Machine::RiscV64 => riscv::apply(rela.kind, &mut image.bytes[dest], value, pc),
            Machine::AArch64 => aarch64::apply(rela.kind, &mut image.bytes[dest], value, pc),
            Machine::X86_64 => unreachable!(),
        }
    }
}

pub(super) fn place(section_address: u64, rela: &Relocation) -> Result<i128> {
    section_address
        .checked_add(rela.offset)
        .map(i128::from)
        .ok_or_else(|| "relocation place overflows".into())
}

fn got_slot(machine: Machine, kind: u32) -> Option<SlotKind> {
    match machine {
        Machine::RiscV64 if kind == riscv::GOT_HI20 => Some(SlotKind::Address),
        Machine::RiscV64 if kind == riscv::TLS_GOT_HI20 => Some(SlotKind::ThreadOffset),
        Machine::RiscV64 if kind == riscv::TLS_GD_HI20 => Some(SlotKind::DynamicIndex),
        Machine::AArch64 if aarch64::uses_got(kind) => Some(SlotKind::Address),
        Machine::AArch64 if aarch64::uses_initial_exec_tls(kind) => Some(SlotKind::ThreadOffset),
        Machine::AArch64 if aarch64::uses_tls_descriptor(kind) => Some(SlotKind::TlsDescriptor),
        _ => None,
    }
}

fn is_call(machine: Machine, kind: u32) -> bool {
    match machine {
        Machine::RiscV64 => riscv::is_call(kind),
        Machine::AArch64 => aarch64::is_call(kind),
        Machine::X86_64 => false,
    }
}

fn is_local_tls(machine: Machine, kind: u32) -> bool {
    match machine {
        Machine::RiscV64 => riscv::is_local_tls(kind),
        Machine::AArch64 => aarch64::is_local_tls(kind),
        Machine::X86_64 => false,
    }
}

fn is_narrow_absolute(machine: Machine, kind: u32) -> bool {
    match machine {
        Machine::RiscV64 => riscv::is_narrow_absolute(kind),
        Machine::AArch64 => aarch64::is_narrow_absolute(kind),
        Machine::X86_64 => false,
    }
}

fn is_direct_relative(machine: Machine, kind: u32) -> bool {
    match machine {
        Machine::RiscV64 => riscv::is_direct_relative(kind),
        Machine::AArch64 => aarch64::is_direct_relative(kind),
        Machine::X86_64 => false,
    }
}

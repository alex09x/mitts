/*
 * Mitts Link — ELF position-independent executable metadata
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod dynamic;

use crate::bytes::{index, Result};
use crate::image::{put, Image, SectionHeaders, EHDR, PHDR};
use crate::imports::{DynamicSymbols, Exports};
use crate::object::Object;
use crate::startup::Startup;
use dynamic::{Dynamic, Rela};
const PT_PHDR: u32 = 6;
const PT_INTERP: u32 = 3;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_RELRO: u32 = 0x6474_e552;

pub struct Pie<'a> {
    pub machine: crate::elf::Machine,
    interpreter: Option<&'a [u8]>,
    interpreter_at: u64,
    dynamic: Dynamic,
    relro_start: u64,
    relro_size: u64,
    relocs: Vec<Rela>,
    fixed_writes: Vec<(u64, u64)>,
}

impl<'a> Pie<'a> {
    pub fn new(
        interpreter: Option<&'a [u8]>,
        relocation_count: usize,
        tables: DynamicSymbols,
        startup_count: usize,
        static_tls: bool,
        machine: crate::elf::Machine,
    ) -> Result<Self> {
        if interpreter.is_some_and(|path| path.len() >= 4096 || path.contains(&0)) {
            return Err("ELF interpreter path is invalid or exceeds PATH_MAX".into());
        }
        Ok(Self {
            machine,
            interpreter,
            interpreter_at: 0,
            dynamic: Dynamic::new(
                tables,
                relocation_count,
                startup_count,
                interpreter.is_some(),
                static_tls,
                machine.dynamic_relative(),
            )?,
            relro_start: 0,
            relro_size: 0,
            relocs: Vec::new(),
            fixed_writes: Vec::new(),
        })
    }

    pub fn prefix_headers(&self) -> usize {
        2 * usize::from(self.interpreter.is_some())
    }

    pub fn is_shared(&self) -> bool {
        self.interpreter.is_none()
    }

    pub fn extra_headers(&self) -> usize {
        self.prefix_headers() + 2
    }

    pub fn place_readonly(&mut self, cursor: u64) -> Result<u64> {
        self.interpreter_at = cursor;
        self.dynamic
            .place_readonly(cursor + self.interpreter_size())
    }

    pub fn begin_relro(&mut self, cursor: u64) -> u64 {
        self.relro_start = cursor;
        self.dynamic.dynamic_at = cursor;
        cursor + self.dynamic.size()
    }

    pub fn finish_relro(&mut self, page_end: u64) {
        self.relro_size = page_end - self.relro_start;
    }

    pub fn relative(&mut self, target: u64, addend: u64) -> Result<()> {
        self.relocate(target, 0, self.machine.dynamic_relative(), addend)
    }

    // Called after write has sorted and serialized the loader entries.
    pub(crate) fn relative_addend_offset(&self, target: u64) -> Option<usize> {
        let count = self
            .relocs
            .partition_point(|entry| entry.kind == self.machine.dynamic_relative());
        let index = self.relocs[..count]
            .binary_search_by_key(&target, |entry| entry.target)
            .ok()?;
        self.dynamic.rela_addend_offset(index)
    }

    pub fn import(&mut self, target: u64, symbol: u32, kind: u32, addend: u64) -> Result<()> {
        self.relocate(target, symbol, kind, addend)
    }

    fn relocate(&mut self, target: u64, symbol: u32, kind: u32, addend: u64) -> Result<()> {
        if self.relocs.len() as u64 == self.dynamic.relocation_count() {
            return Err("more loader relocations were emitted than planned".into());
        }
        self.relocs.push(Rela {
            target,
            symbol,
            kind,
            addend,
        });
        Ok(())
    }

    pub fn fixed_write(&mut self, start: u64, size: usize) {
        if self.dynamic.relocation_count() != 0 {
            self.fixed_writes.push((start, start + size as u64));
        }
    }

    pub fn write(
        &mut self,
        bytes: &mut [u8],
        phdr_count: usize,
        suffix_index: usize,
    ) -> Result<()> {
        if self.relocs.len() as u64 != self.dynamic.relocation_count() {
            return Err("loader relocation count differs from the planned table".into());
        }
        self.relocs.sort_unstable_by_key(|entry| entry.target);
        self.check_write_overlaps()?;
        let relative = self.machine.dynamic_relative();
        self.relocs.sort_by_key(|entry| entry.kind != relative);
        self.dynamic.write(bytes, &self.relocs)?;
        if let Some(path) = self.interpreter {
            let interp = index(self.interpreter_at)?;
            bytes[interp..interp + path.len()].copy_from_slice(path);
            program_header(
                bytes,
                0,
                PT_PHDR,
                4,
                EHDR as u64,
                (phdr_count * PHDR) as u64,
                8,
            );
            program_header(
                bytes,
                1,
                PT_INTERP,
                4,
                self.interpreter_at,
                self.interpreter_size(),
                1,
            );
        }
        program_header(
            bytes,
            suffix_index,
            PT_DYNAMIC,
            6,
            self.dynamic.dynamic_at,
            self.dynamic.size(),
            8,
        );
        program_header(
            bytes,
            suffix_index + 1,
            PT_GNU_RELRO,
            4,
            self.relro_start,
            self.relro_size,
            1,
        );
        Ok(())
    }

    fn check_write_overlaps(&mut self) -> Result<()> {
        let Some((first, last)) = self.relocs.first().zip(self.relocs.last()) else {
            return Ok(());
        };
        // Loader writes are sorted by address. A TLS descriptor is two words.
        let start = first.target;
        let end = last.target + self.machine.loader_write_size(last.kind);
        self.fixed_writes
            .retain(|&(fixed_start, fixed_end)| fixed_start < end && fixed_end > start);
        self.fixed_writes.sort_unstable_by_key(|&(start, _)| start);
        let mut fixed = self.fixed_writes.iter().peekable();
        let mut preceding_end = 0;
        for entry in &self.relocs {
            let start = entry.target;
            let end = start + self.machine.loader_write_size(entry.kind);
            while fixed.peek().is_some_and(|&&(offset, _)| offset < end) {
                let &(_, end) = fixed.next().expect("peeked a pending write");
                preceding_end = preceding_end.max(end);
            }
            if preceding_end > start {
                return Err("relocation overlaps a PIE loader fixup".into());
            }
            preceding_end = end;
        }
        Ok(())
    }

    pub fn add_sections(
        &self,
        headers: &mut SectionHeaders,
        got_offset: Option<usize>,
        got_size: u64,
        plt_offset: Option<usize>,
        plt_size: u64,
    ) {
        const A: u64 = 2;
        const WA: u64 = 3;
        self.dynamic.add_export_sections(headers);
        if self.interpreter.is_some() {
            headers.add(
                b".interp",
                1,
                A,
                self.interpreter_at,
                self.interpreter_size(),
                1,
            );
        }
        self.dynamic.add_sections(headers);
        if let Some(offset) = got_offset {
            headers.add(b".got", 1, WA, offset as u64, got_size, 8);
        }
        if let Some(offset) = plt_offset {
            headers.add(b".plt.got", 1, 6, offset as u64, plt_size, 16);
        }
    }

    pub fn bind_exports(
        &mut self,
        exports: &Exports,
        objects: &[Object<'_>],
        image: &Image,
        has_unwind: bool,
        startup: &Startup,
    ) -> Result<()> {
        self.dynamic
            .bind_exports(exports, objects, image, has_unwind, startup)
    }

    pub fn set_startup_tags(&mut self, tags: Vec<(u64, u64)>) -> Result<()> {
        self.dynamic.set_startup_tags(tags)
    }

    fn interpreter_size(&self) -> u64 {
        self.interpreter.map_or(0, |path| path.len() as u64 + 1)
    }
}

fn program_header(
    bytes: &mut [u8],
    number: usize,
    kind: u32,
    flags: u32,
    offset: u64,
    size: u64,
    align: u64,
) {
    let at = EHDR + number * PHDR;
    put(bytes, at, kind.to_le_bytes());
    put(bytes, at + 4, flags.to_le_bytes());
    put(bytes, at + 8, offset.to_le_bytes());
    put(bytes, at + 16, offset.to_le_bytes());
    put(bytes, at + 24, offset.to_le_bytes());
    put(bytes, at + 32, size.to_le_bytes());
    put(bytes, at + 40, size.to_le_bytes());
    put(bytes, at + 48, align.to_le_bytes());
}

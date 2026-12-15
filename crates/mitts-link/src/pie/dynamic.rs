/*
 * Mitts Link — Encoding of ELF dynamic symbol and relocation tables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, string, u32_at, Result};
use crate::image::{align, put, Image, SectionHeaders};
use crate::imports::{DynamicSymbols, Exports, SYM_BYTES};
use crate::object::Object;

const RELA_SIZE: u64 = 24;
const DYN_SIZE: u64 = 16;

pub struct Rela {
    pub target: u64,
    pub symbol: u32,
    pub kind: u32,
    pub addend: u64,
}

pub struct Dynamic {
    tables: DynamicSymbols,
    pub dynamic_at: u64,
    dynstr_at: u64,
    dynsym_at: u64,
    hash_at: u64,
    versym_at: u64,
    verneed_at: u64,
    rela_at: u64,
    rela_size: u64,
    startup_count: usize,
    startup_tags: Vec<(u64, u64)>,
    executable: bool,
    static_tls: bool,
    relative_kind: u32,
}

impl Dynamic {
    pub fn new(
        tables: DynamicSymbols,
        count: usize,
        startup_count: usize,
        executable: bool,
        static_tls: bool,
        relative_kind: u32,
    ) -> Result<Self> {
        let rela_size = (count as u64)
            .checked_mul(RELA_SIZE)
            .ok_or("dynamic relocation table size overflows")?;
        Ok(Self {
            tables,
            dynamic_at: 0,
            dynstr_at: 0,
            dynsym_at: 0,
            hash_at: 0,
            versym_at: 0,
            verneed_at: 0,
            rela_at: 0,
            rela_size,
            startup_count,
            startup_tags: Vec::new(),
            executable,
            static_tls,
            relative_kind,
        })
    }

    pub fn place_readonly(&mut self, cursor: u64) -> Result<u64> {
        self.dynstr_at = cursor;
        self.dynsym_at = align(cursor + self.tables.strings.len() as u64, 8)?;
        self.hash_at = self.dynsym_at + self.tables.symbols.len() as u64;
        let mut end = self.hash_at + self.hash_size();
        if !self.tables.versions.is_empty() {
            self.versym_at = end;
            self.verneed_at = align(end + self.tables.versions.len() as u64 * 2, 4)?;
            end = self.verneed_at + self.tables.verneed.len() as u64;
        }
        self.rela_at = if self.rela_size == 0 {
            end
        } else {
            align(end, 8)?
        };
        self.rela_at
            .checked_add(self.rela_size)
            .ok_or_else(|| "dynamic relocation table exceeds the address space".into())
    }

    pub fn size(&self) -> u64 {
        let mut tags = 8
            + u64::from(self.tables.soname.is_some())
            + u64::from(self.tables.runtime_path.is_some())
            + self.tables.needed.len() as u64
            + self.startup_count as u64;
        if self.rela_size != 0 {
            tags += 4;
        }
        if !self.tables.versions.is_empty() {
            tags += 3;
        }
        DYN_SIZE * tags
    }

    pub fn relocation_count(&self) -> u64 {
        self.rela_size / RELA_SIZE
    }

    pub(super) fn rela_addend_offset(&self, index: usize) -> Option<usize> {
        let addend = index as u64 * RELA_SIZE + 16;
        (addend < self.rela_size)
            .then(|| usize::try_from(self.rela_at + addend).ok())
            .flatten()
    }

    pub fn bind_exports(
        &mut self,
        exports: &Exports,
        objects: &[Object<'_>],
        image: &Image,
        has_unwind: bool,
        startup: &crate::startup::Startup,
    ) -> Result<()> {
        exports.bind(&mut self.tables, objects, image, has_unwind, startup)
    }

    pub fn set_startup_tags(&mut self, tags: Vec<(u64, u64)>) -> Result<()> {
        if tags.len() != self.startup_count {
            return Err("startup tag count differs from the planned dynamic table".into());
        }
        self.startup_tags = tags;
        Ok(())
    }

    pub fn add_export_sections(&self, headers: &mut SectionHeaders) {
        for section in &self.tables.export_sections {
            section.add_header(headers);
        }
    }

    pub fn write(&self, bytes: &mut [u8], relocs: &[Rela]) -> Result<()> {
        copy(bytes, self.dynstr_at, &self.tables.strings)?;
        copy(bytes, self.dynsym_at, &self.tables.symbols)?;
        self.write_hash(bytes)?;
        if !self.tables.versions.is_empty() {
            let start = index(self.versym_at)?;
            for (id, version) in self.tables.versions.iter().enumerate() {
                put(bytes, start + id * 2, version.to_le_bytes());
            }
            copy(bytes, self.verneed_at, &self.tables.verneed)?;
        }
        let rela = index(self.rela_at)?;
        for (i, entry) in relocs.iter().enumerate() {
            let at = rela + i * RELA_SIZE as usize;
            let info = (u64::from(entry.symbol) << 32) | u64::from(entry.kind);
            put(bytes, at, entry.target.to_le_bytes());
            put(bytes, at + 8, info.to_le_bytes());
            put(bytes, at + 16, entry.addend.to_le_bytes());
        }
        self.write_tags(bytes, relocs)
    }

    fn write_hash(&self, bytes: &mut [u8]) -> Result<()> {
        let start = index(self.hash_at)?;
        let symbols = self.tables.symbols.len() / SYM_BYTES;
        let buckets = self.hash_buckets();
        put(bytes, start, (buckets as u32).to_le_bytes());
        put(bytes, start + 4, (symbols as u32).to_le_bytes());
        let chains = start + 8 + buckets * 4;
        for index in self.tables.first_export..symbols {
            let name_offset = u32_at(&self.tables.symbols, index * SYM_BYTES)?;
            let name = string(&self.tables.strings, name_offset)?;
            let bucket = start + 8 + elf_hash(name) as usize % buckets * 4;
            let previous = u32_at(bytes, bucket)?;
            put(bytes, chains + index * 4, previous.to_le_bytes());
            put(bytes, bucket, (index as u32).to_le_bytes());
        }
        Ok(())
    }

    pub fn add_sections(&self, headers: &mut SectionHeaders) {
        const A: u64 = 2;
        const WA: u64 = 3;
        let dynstr = headers.next_index();
        headers.add(
            b".dynstr",
            3,
            A,
            self.dynstr_at,
            self.tables.strings.len() as u64,
            1,
        );
        let dynsym = headers.next_index();
        let symbols = headers.add(
            b".dynsym",
            11,
            A,
            self.dynsym_at,
            self.tables.symbols.len() as u64,
            8,
        );
        put(symbols, 40, dynstr.to_le_bytes());
        put(symbols, 44, 1u32.to_le_bytes());
        put(symbols, 56, (SYM_BYTES as u64).to_le_bytes());
        let hash = headers.add(b".hash", 5, A, self.hash_at, self.hash_size(), 4);
        put(hash, 40, dynsym.to_le_bytes());
        put(hash, 56, 4u64.to_le_bytes());
        if !self.tables.versions.is_empty() {
            let versym = headers.add(
                b".gnu.version",
                0x6fff_ffff,
                A,
                self.versym_at,
                self.tables.versions.len() as u64 * 2,
                2,
            );
            put(versym, 40, dynsym.to_le_bytes());
            put(versym, 56, 2u64.to_le_bytes());
            let verneed = headers.add(
                b".gnu.version_r",
                0x6fff_fffe,
                A,
                self.verneed_at,
                self.tables.verneed.len() as u64,
                4,
            );
            put(verneed, 40, dynstr.to_le_bytes());
            put(verneed, 44, self.tables.verneed_count.to_le_bytes());
        }
        if self.rela_size != 0 {
            let rela = headers.add(b".rela.dyn", 4, A, self.rela_at, self.rela_size, 8);
            put(rela, 40, dynsym.to_le_bytes());
            put(rela, 56, RELA_SIZE.to_le_bytes());
        }
        let dynamic = headers.add(b".dynamic", 6, WA, self.dynamic_at, self.size(), 8);
        put(dynamic, 40, dynstr.to_le_bytes());
        put(dynamic, 56, DYN_SIZE.to_le_bytes());
    }

    fn write_tags(&self, bytes: &mut [u8], relocs: &[Rela]) -> Result<()> {
        let mut at = index(self.dynamic_at)?;
        let mut tag = |kind: u64, value: u64| {
            put(bytes, at, kind.to_le_bytes());
            put(bytes, at + 8, value.to_le_bytes());
            at += DYN_SIZE as usize;
        };
        for &needed in &self.tables.needed {
            tag(1, u64::from(needed)); // DT_NEEDED
        }
        if let Some(name) = self.tables.soname {
            tag(14, u64::from(name)); // DT_SONAME
        }
        if let Some((new_dtags, path)) = self.tables.runtime_path {
            tag(if new_dtags { 29 } else { 15 }, u64::from(path)); // DT_RUNPATH / DT_RPATH
        }
        for &(kind, value) in &self.startup_tags {
            tag(kind, value);
        }
        tag(4, self.hash_at); // DT_HASH
        tag(5, self.dynstr_at); // DT_STRTAB
        tag(6, self.dynsym_at); // DT_SYMTAB
        tag(10, self.tables.strings.len() as u64); // DT_STRSZ
        tag(11, SYM_BYTES as u64); // DT_SYMENT
        if self.rela_size != 0 {
            tag(7, self.rela_at); // DT_RELA
            tag(8, self.rela_size); // DT_RELASZ
            tag(9, RELA_SIZE); // DT_RELAENT
            let relative = relocs
                .iter()
                .take_while(|r| r.kind == self.relative_kind)
                .count();
            tag(0x6fff_fff9, relative as u64); // DT_RELACOUNT
        }
        if !self.tables.versions.is_empty() {
            tag(0x6fff_fff0, self.versym_at); // DT_VERSYM
            tag(0x6fff_fffe, self.verneed_at); // DT_VERNEED
            tag(0x6fff_ffff, u64::from(self.tables.verneed_count)); // DT_VERNEEDNUM
        }
        if self.executable {
            tag(21, 0); // DT_DEBUG
            tag(0x6fff_fffb, 0x0800_0000); // DT_FLAGS_1, DF_1_PIE
        } else {
            // GOT-backed calls use eager binding, including under RTLD_LAZY.
            tag(30, 8 | (16 * u64::from(self.static_tls))); // DT_FLAGS, DF_BIND_NOW | DF_STATIC_TLS
            tag(0x6fff_fffb, 1); // DT_FLAGS_1, DF_1_NOW
        }
        tag(0, 0); // DT_NULL
        Ok(())
    }

    fn hash_size(&self) -> u64 {
        8 + (self.hash_buckets() + self.tables.symbols.len() / SYM_BYTES) as u64 * 4
    }

    fn hash_buckets(&self) -> usize {
        let exported = self.tables.symbols.len() / SYM_BYTES - self.tables.first_export;
        exported.next_power_of_two()
    }
}

fn elf_hash(name: &[u8]) -> u32 {
    let mut hash = 0u32;
    for &byte in name {
        hash = (hash << 4u32).wrapping_add(u32::from(byte));
        let high = hash & 0xf000_0000;
        hash ^= high >> 24;
        hash &= !high;
    }
    hash
}

fn copy(bytes: &mut [u8], offset: u64, data: &[u8]) -> Result<()> {
    let offset = index(offset)?;
    bytes[offset..offset + data.len()].copy_from_slice(data);
    Ok(())
}

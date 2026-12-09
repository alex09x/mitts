/*
 * Mitts Link — ELF section header emission
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::put;

const HEADER_SIZE: usize = 64;

pub struct SectionHeaders {
    strings: Vec<u8>,
    records: Vec<[u8; HEADER_SIZE]>,
    base: u64,
}

impl SectionHeaders {
    pub fn new(base: u64) -> Self {
        Self {
            strings: vec![0],
            records: vec![[0; HEADER_SIZE]],
            base,
        }
    }

    pub fn add(
        &mut self,
        name: &[u8],
        kind: u32,
        flags: u64,
        offset: u64,
        size: u64,
        align: u64,
    ) -> &mut [u8; HEADER_SIZE] {
        let mut header = [0; HEADER_SIZE];
        put(&mut header, 0, (self.strings.len() as u32).to_le_bytes());
        put(&mut header, 4, kind.to_le_bytes());
        put(&mut header, 8, flags.to_le_bytes());
        if flags & 2 != 0 {
            put(&mut header, 16, (self.base + offset).to_le_bytes());
        }
        put(&mut header, 24, offset.to_le_bytes());
        put(&mut header, 32, size.to_le_bytes());
        put(&mut header, 48, align.to_le_bytes());
        self.strings.extend_from_slice(name);
        self.strings.push(0);
        self.records.push(header);
        self.records
            .last_mut()
            .expect("just pushed a section header")
    }

    pub fn next_index(&self) -> u32 {
        self.records.len() as u32
    }

    pub fn write(mut self, bytes: &mut Vec<u8>) {
        if self.records.len() == 1 {
            return;
        }
        let names_index = self.next_index();
        let names_size = self.strings.len() + b".shstrtab\0".len();
        self.add(b".shstrtab", 3, 0, bytes.len() as u64, names_size as u64, 1);
        bytes.extend(self.strings);
        let offset = bytes.len().next_multiple_of(8);
        bytes.resize(offset, 0);
        let count = self.records.len();
        let count_field = if count >= 0xff00 {
            put(&mut self.records[0], 32, (count as u64).to_le_bytes());
            0
        } else {
            count as u16
        };
        let names_field = if names_index >= 0xff00 {
            put(&mut self.records[0], 40, names_index.to_le_bytes());
            u16::MAX
        } else {
            names_index as u16
        };
        for record in &self.records {
            bytes.extend_from_slice(record);
        }
        put(bytes, 40, (offset as u64).to_le_bytes());
        put(bytes, 58, (HEADER_SIZE as u16).to_le_bytes());
        put(bytes, 60, count_field.to_le_bytes());
        put(bytes, 62, names_field.to_le_bytes());
    }
}

/*
 * Mitts Link — Early checks of allocated input section sizes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::{SectionTable, SYMTAB};

pub const PADDING_MASK_BYTES: usize = 64;
const MAX_PROBE_BYTES: usize = 256 * 1024;

pub struct PaddingMask(pub [u8; PADDING_MASK_BYTES]);

impl PaddingMask {
    pub fn for_sections(sections: impl Iterator<Item = usize>) -> Self {
        let mut mask = Self([0; PADDING_MASK_BYTES]);
        for section in sections {
            for bit in indices(section) {
                mask.0[bit / 8] |= 1 << (bit % 8);
            }
        }
        mask
    }

    fn contains(&self, section: usize) -> bool {
        indices(section)
            .into_iter()
            .all(|bit| self.0[bit / 8] & (1 << (bit % 8)) != 0)
    }
}

fn indices(section: usize) -> [usize; 2] {
    // This summary only skips size checks. Collisions still require the full proof.
    let mixed = (section as u32).wrapping_mul(0x9e37_79b1);
    let mask = PADDING_MASK_BYTES * 8 - 1;
    [section & mask, ((mixed >> 16) as usize) & mask]
}

pub fn saved_allocation_sizes(
    bytes: &[u8],
    padding: &PaddingMask,
    include_symbol_values: bool,
) -> Option<[u8; 32]> {
    let table = SectionTable::read(bytes, bytes.len()).ok()?;
    let headers = bytes.get(table.range)?;
    let symbols = if include_symbol_values {
        bytes.get(symbol_range(headers, bytes.len())?)?
    } else {
        &[]
    };
    Some(with_symbol_values(headers, padding, symbols))
}

pub fn probe_allocation_sizes(
    size: usize,
    padding: &PaddingMask,
    include_symbol_values: bool,
    mut read_at: impl FnMut(usize, &mut [u8]) -> std::io::Result<()>,
) -> Option<[u8; 32]> {
    let mut header = [0; 64];
    read_at(0, &mut header).ok()?;
    let table = SectionTable::read_with(&header, size, |start| {
        let mut first = [0; 64];
        read_at(start, &mut first).map_err(|error| error.to_string())?;
        Ok(first)
    })
    .ok()?;
    if table.range.len() > MAX_PROBE_BYTES {
        return None;
    }
    let mut bytes = vec![0; table.range.len()];
    read_at(table.range.start, &mut bytes).ok()?;
    let range = if include_symbol_values {
        symbol_range(&bytes, size)?
    } else {
        0..0
    };
    let mut symbols = vec![0; range.len()];
    if !symbols.is_empty() {
        read_at(range.start, &mut symbols).ok()?;
    }
    Some(with_symbol_values(&bytes, padding, &symbols))
}

fn symbol_range(headers: &[u8], size: usize) -> Option<Range<usize>> {
    let Some(header) = headers
        .as_chunks::<64>()
        .0
        .iter()
        .find(|header| u32::from_le_bytes(header[4..8].try_into().unwrap()) == SYMTAB)
    else {
        return Some(0..0);
    };
    let offset = usize::try_from(u64::from_le_bytes(header[24..32].try_into().ok()?)).ok()?;
    let len = usize::try_from(u64::from_le_bytes(header[32..40].try_into().ok()?)).ok()?;
    if !len.is_multiple_of(24) {
        return None;
    }
    if len > MAX_PROBE_BYTES {
        return Some(0..0);
    }
    crate::bytes::range(offset, len, size).ok()
}

fn with_symbol_values(headers: &[u8], padding: &PaddingMask, symbols: &[u8]) -> [u8; 32] {
    let allocations = fingerprint(headers, padding);
    if symbols.is_empty() {
        return allocations;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&allocations);
    // A symbol's section-relative value is required by the full proof.
    // Sizes and names can change under the proof's padding and rename rules.
    for symbol in symbols.as_chunks::<24>().0 {
        hash.update(&symbol[8..16]);
    }
    *hash.finalize().as_bytes()
}

fn fingerprint(table: &[u8], padding: &PaddingMask) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for (section, header) in table.as_chunks::<64>().0.iter().enumerate() {
        // Only properties that the full semantic proof also requires.
        // The full proof checks the identity, bounds and patchability of each slot.
        let flags = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let may_use_padding = u32::from_le_bytes(header[4..8].try_into().unwrap())
            == super::PROGBITS
            && flags & (super::WRITE | crate::tls::FLAG) == 0
            && padding.contains(section);
        if flags & super::ALLOC == 0 || may_use_padding {
            hasher.update(&[0]);
        } else {
            hasher.update(&[1]);
            hasher.update(&header[32..40]); // sh_size
        }
    }
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::{fingerprint, probe_allocation_sizes, saved_allocation_sizes, PaddingMask};

    #[test]
    fn size_probe_ignores_file_offsets_and_non_allocated_sizes() {
        let mut headers = [[0; 64]; 2];
        headers[0][8] = super::super::ALLOC as u8;
        headers[0][32] = 20;
        headers[1][32] = 32;
        let padding = PaddingMask::for_sections(std::iter::empty());
        let expected = fingerprint(headers.as_flattened(), &padding);
        headers[0][24] = 8;
        headers[1][32] = 64;
        assert_eq!(fingerprint(headers.as_flattened(), &padding), expected);
        headers[0][32] = 21;
        assert_ne!(fingerprint(headers.as_flattened(), &padding), expected);
    }

    #[test]
    fn only_recorded_padding_slots_relax_the_size_probe() {
        let mut headers = [[0; 64]; 4];
        for header in &mut headers[1..] {
            header[4] = super::super::PROGBITS as u8;
            header[8] = (super::super::ALLOC | super::super::EXEC) as u8;
            header[32] = 20;
        }
        let padding = PaddingMask::for_sections([2].into_iter());
        let expected = fingerprint(headers.as_flattened(), &padding);
        headers[2][32] = 21;
        assert_eq!(fingerprint(headers.as_flattened(), &padding), expected);
        headers[3][32] = 21;
        assert_ne!(fingerprint(headers.as_flattened(), &padding), expected);
    }

    #[test]
    fn layout_probe_detects_moved_symbols_in_a_same_length_object() {
        const SYMBOL_TABLE: usize = 64 + 3 * 64;
        let mut object = [0; SYMBOL_TABLE + 24];
        object[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        object[16] = 1; // ET_REL
        object[18] = 62; // EM_X86_64
        object[20] = 1; // ELF version
        object[40] = 64; // Section table offset
        object[58] = 64; // Section header size
        object[60] = 3; // Section count
        object[62] = 2; // Section name table index
        object[132] = 2; // SHT_SYMTAB
        object[152..160].copy_from_slice(&(SYMBOL_TABLE as u64).to_le_bytes());
        object[160] = 24; // Symbol table size
        object[196] = 3; // SHT_STRTAB
        let padding = PaddingMask::for_sections(std::iter::empty());
        let probe = |bytes: &[u8]| {
            probe_allocation_sizes(bytes.len(), &padding, true, |offset, read| {
                read.copy_from_slice(&bytes[offset..offset + read.len()]);
                Ok(())
            })
        };
        let original = saved_allocation_sizes(&object, &padding, true).unwrap();
        assert_eq!(probe(&object), Some(original));
        object[SYMBOL_TABLE + 16] = 8; // st_size
        assert_eq!(probe(&object), Some(original));
        object[SYMBOL_TABLE + 8] = 4; // st_value
        let changed = probe(&object).unwrap();
        assert_ne!(changed, original);
        assert_eq!(
            saved_allocation_sizes(&object, &padding, true),
            Some(changed)
        );
    }
}

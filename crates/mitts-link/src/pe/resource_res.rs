/*
 * Mitts Link — Windows .res input parser
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::resource_tree::{Directory, Key};
use crate::bytes::{range, u16_at, u32_at, Result};

pub(super) fn looks_like(data: &[u8]) -> bool {
    data.get(..8) == Some([0, 0, 0, 0, 32, 0, 0, 0].as_slice())
}

fn word_or_name(data: &[u8], cursor: &mut usize, end: usize) -> Result<Key> {
    range(*cursor, 2, end)?;
    let first = u16_at(data, *cursor)?;
    *cursor += 2;
    if first == 0xffff {
        range(*cursor, 2, end)?;
        let value = u16_at(data, *cursor)?;
        *cursor += 2;
        return Ok(Key::Id(u32::from(value)));
    }
    let mut text = Vec::new();
    let mut current = first;
    while current != 0 {
        text.push(current);
        range(*cursor, 2, end)?;
        current = u16_at(data, *cursor)?;
        *cursor += 2;
    }
    Ok(Key::Name(text))
}

pub(super) fn read(data: &[u8]) -> Result<Directory> {
    if !looks_like(data) {
        return Err("invalid Windows resource file header".into());
    }
    let mut result = Directory::default();
    let mut at = 0usize;
    let mut first = true;
    while at < data.len() {
        range(at, 8, data.len())?;
        let size = u32_at(data, at)? as usize;
        let header = u32_at(data, at + 4)? as usize;
        if header < 8 {
            return Err("invalid Windows resource header size".into());
        }
        let end = at
            .checked_add(header)
            .ok_or("Windows resource header overflow")?;
        range(at, header, data.len())?;
        let mut cursor = at + 8;
        let kind = word_or_name(data, &mut cursor, end)?;
        let name = word_or_name(data, &mut cursor, end)?;
        cursor = cursor
            .checked_add(3)
            .ok_or("Windows resource header overflow")?
            & !3;
        range(cursor, 16, end)?;
        let language = u16_at(data, cursor + 6)?;
        let bytes = range(end, size, data.len())?;
        if first {
            if size != 0 || !matches!(kind, Key::Id(0)) || !matches!(name, Key::Id(0)) {
                return Err("invalid Windows resource file header".into());
            }
            first = false;
        } else {
            result.add_resource(kind, name, language, &data[bytes.clone()])?;
        }
        at = bytes
            .end
            .checked_add(3)
            .ok_or("Windows resource offset overflow")?
            & !3;
        if at > data.len() {
            return Err("truncated Windows resource padding".into());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn rejects_truncated_resource_records() {
        let mut data = vec![0u8; 72];
        data[4..8].copy_from_slice(&32u32.to_le_bytes());
        data[8..10].copy_from_slice(&0xffffu16.to_le_bytes());
        data[12..14].copy_from_slice(&0xffffu16.to_le_bytes());
        data[32..36].copy_from_slice(&6u32.to_le_bytes());
        data[36..40].copy_from_slice(&32u32.to_le_bytes());
        data[40..42].copy_from_slice(&0xffffu16.to_le_bytes());
        data[42..44].copy_from_slice(&10u16.to_le_bytes());
        data[44..46].copy_from_slice(&0xffffu16.to_le_bytes());
        data[46..48].copy_from_slice(&1u16.to_le_bytes());
        data[54..56].copy_from_slice(&1033u16.to_le_bytes());
        data[64..70].copy_from_slice(&[1, 0, 2, 0, 3, 0]);
        assert!(read(&data).is_ok());
        for length in 0..data.len() {
            if length != 32 {
                assert!(read(&data[..length]).is_err(), "accepted {length} bytes");
            }
        }
    }
}

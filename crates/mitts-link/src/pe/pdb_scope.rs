/*
 * Mitts Link — PDB symbol scope links
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, Result};

// CodeView object files leave these links unset; PDBs use offsets from the
// beginning of the module stream, including its four-byte signature.
pub(super) fn rewrite(stream: &mut [u8]) -> Result<()> {
    range(0, 4, stream.len())?;
    let mut stack = Vec::<(usize, u16)>::new();
    let mut at = 4usize;
    while at < stream.len() {
        let length = usize::from(u16_at(stream, at)?);
        if length < 2 {
            return Err("invalid PDB symbol record length".into());
        }
        let end = at
            .checked_add(2)
            .and_then(|n| n.checked_add(length))
            .ok_or("PDB symbol offset overflows")?;
        range(at, end - at, stream.len())?;
        let kind = u16_at(stream, at + 2)?;
        match kind {
            0x110f | 0x1110 | 0x114d => {
                if length < if kind == 0x114d { 10 } else { 14 } {
                    return Err("truncated PDB scope record".into());
                }
                let parent = stack.last().map_or(Ok(0), |(offset, _)| {
                    u32::try_from(*offset).map_err(|_| "PDB symbol offset overflows")
                })?;
                stream[at + 4..at + 8].copy_from_slice(&parent.to_le_bytes());
                stream[at + 8..at + 12].copy_from_slice(&0u32.to_le_bytes());
                if kind != 0x114d {
                    stream[at + 12..at + 16].copy_from_slice(&0u32.to_le_bytes());
                }
                stack.push((at, if kind == 0x114d { 0x114e } else { 0x0006 }));
            }
            0x0006 | 0x114e => {
                let (start, expected) = stack.pop().ok_or("unmatched PDB scope end")?;
                if kind != expected {
                    return Err("mismatched PDB scope end".into());
                }
                let offset = u32::try_from(at).map_err(|_| "PDB symbol offset overflows")?;
                stream[start + 8..start + 12].copy_from_slice(&offset.to_le_bytes());
            }
            _ => {}
        }
        at = end;
    }
    if !stack.is_empty() {
        return Err("unclosed PDB symbol scope".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn rewrites_nested_scope_offsets_and_rejects_mismatched_ends() {
        let mut stream = 4u32.to_le_bytes().to_vec();
        stream.extend(14u16.to_le_bytes());
        stream.extend(0x1110u16.to_le_bytes());
        stream.extend([0u8; 12]);
        stream.extend(10u16.to_le_bytes());
        stream.extend(0x114du16.to_le_bytes());
        stream.extend([0u8; 8]);
        stream.extend(2u16.to_le_bytes());
        stream.extend(0x114eu16.to_le_bytes());
        stream.extend(2u16.to_le_bytes());
        stream.extend(0x0006u16.to_le_bytes());
        rewrite(&mut stream).unwrap();
        assert_eq!(u32::from_le_bytes(stream[8..12].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(stream[12..16].try_into().unwrap()), 36);
        assert_eq!(u32::from_le_bytes(stream[24..28].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(stream[28..32].try_into().unwrap()), 32);
        stream[34..36].copy_from_slice(&0x0006u16.to_le_bytes());
        assert!(rewrite(&mut stream).is_err());
    }
}

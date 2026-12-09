/*
 * Mitts Link — Locate Darwin DWARF CIE personality references
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{index, range, u16_at, u32_at, u64_at, Result};

pub(super) struct Fde {
    pub offset: usize,
    pub pc: usize,
    encoding: u8,
}

pub(super) struct Frames {
    pub personalities: Vec<usize>,
    pub entries: Vec<Fde>,
    pub used: usize,
}

impl Fde {
    pub fn range_field(&self) -> usize {
        self.pc + width(self.encoding).expect("FDE scan checks the address encoding")
    }

    pub fn address_field_end(&self) -> usize {
        self.range_field() + (self.range_field() - self.pc)
    }

    pub fn addresses(&self, data: &[u8], address: u64) -> Result<(u64, u64)> {
        let size = width(self.encoding)?;
        let read = |at| -> Result<u64> {
            match size {
                2 => Ok(u64::from(u16_at(data, at)?)),
                4 => Ok(u64::from(u32_at(data, at)?)),
                _ => u64_at(data, at),
            }
        };
        let raw = read(self.pc)?;
        let start = match self.encoding & 0xf0 {
            0 => raw,
            0x10 => address
                .checked_add(self.pc as u64)
                .and_then(|pc| {
                    if self.encoding & 8 == 0 {
                        pc.checked_add(raw)
                    } else {
                        let shift = 64 - size * 8;
                        pc.checked_add_signed((raw << shift) as i64 >> shift)
                    }
                })
                .ok_or("Mach-O FDE address overflows")?,
            _ => return Err("unsupported relative Mach-O FDE address".into()),
        };
        let end = start
            .checked_add(read(self.pc + size)?)
            .ok_or("Mach-O FDE range overflows")?;
        Ok((start, end))
    }
}

fn width(encoding: u8) -> Result<usize> {
    match encoding & 0xf {
        0 | 4 | 0xc => Ok(8),
        2 | 0xa => Ok(2),
        3 | 0xb => Ok(4),
        _ => Err("unsupported Mach-O FDE address encoding".into()),
    }
}

pub(super) fn scan(data: &[u8]) -> Result<Frames> {
    let mut frames = Frames {
        personalities: Vec::new(),
        entries: Vec::new(),
        used: 0,
    };
    let mut cies = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        let len = u32_at(data, offset)?;
        if len == 0 {
            if data[offset..].iter().any(|&byte| byte != 0) {
                return Err("nonzero data after Mach-O EH frame terminator".into());
            }
            break;
        }
        let (header, size, id_size) = if len == u32::MAX {
            (12, index(u64_at(data, offset + 4)?)?, 8)
        } else {
            (4, len as usize, 4)
        };
        let body = range(offset + header, size, data.len())?;
        let contents = &data[body.clone()];
        let id = if id_size == 4 {
            u64::from(u32_at(contents, 0)?)
        } else {
            u64_at(contents, 0)?
        };
        if id == 0 {
            let (at, encoding) = cie(contents, id_size)?;
            if let Some(at) = at {
                frames.personalities.push(body.start + at);
            }
            cies.push((offset, encoding));
        } else {
            let cie = body
                .start
                .checked_sub(index(id)?)
                .ok_or("invalid Mach-O FDE CIE offset")?;
            let entry = cies
                .binary_search_by_key(&cie, |&(offset, _)| offset)
                .map_err(|_| "missing CIE for Mach-O FDE")?;
            let encoding = cies[entry].1;
            let pc = body.start + id_size;
            range(pc, 2 * width(encoding)?, body.end)
                .map_err(|_| "truncated Mach-O FDE address range")?;
            frames.entries.push(Fde {
                offset,
                pc,
                encoding,
            });
        }
        offset = body.end;
    }
    frames.used = offset;
    Ok(frames)
}

fn cie(data: &[u8], mut pos: usize) -> Result<(Option<usize>, u8)> {
    let version = byte(data, &mut pos)?;
    if !matches!(version, 1 | 3) {
        return Err("unsupported Mach-O CIE version".into());
    }
    let length = data[pos..]
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("unterminated Mach-O CIE augmentation")?;
    let augmentation = &data[pos..pos + length];
    if augmentation.is_empty() {
        return Ok((None, 0));
    }
    let augmentation = augmentation
        .strip_prefix(b"z")
        .ok_or("unsupported Mach-O CIE augmentation")?;
    pos += length + 1;
    let _ = leb(data, &mut pos)?; // Code alignment.
    let _ = leb(data, &mut pos)?; // Data alignment; only its encoded length matters.
    if version == 1 {
        let _ = byte(data, &mut pos)?;
    } else {
        let _ = leb(data, &mut pos)?;
    }
    let size = leb(data, &mut pos)?;
    let end = range(pos, index(size)?, data.len())?.end;
    let mut result = None;
    let mut encoding = 0;
    for &kind in augmentation {
        match kind {
            b'L' => {
                let _ = byte(&data[..end], &mut pos)?;
            }
            b'R' => encoding = byte(&data[..end], &mut pos)?,
            b'S' | b'B' => {}
            b'P' => {
                if byte(&data[..end], &mut pos)? != 0x9b || result.is_some() {
                    return Err("unsupported Mach-O CIE personality encoding".into());
                }
                result = Some(pos);
                pos = range(pos, 4, end)?.end;
            }
            _ => return Err("unknown Mach-O CIE augmentation".into()),
        }
    }
    Ok((result, encoding))
}

fn byte(data: &[u8], pos: &mut usize) -> Result<u8> {
    let value = *data.get(*pos).ok_or("truncated Mach-O CIE")?;
    *pos += 1;
    Ok(value)
}

fn leb(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0;
    for shift in (0..64).step_by(7) {
        let value = byte(data, pos)?;
        if shift == 63 && value & 0x7e != 0 {
            return Err("oversized Mach-O CIE integer".into());
        }
        result |= u64::from(value & 0x7f) << shift;
        if value & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err("unterminated Mach-O CIE integer".into())
}

#[cfg(test)]
mod tests {
    use super::{scan, Fde};

    #[test]
    fn pc_relative_fde_uses_the_declared_signedness() {
        let data = [0, 0x80, 1, 0];
        let mut fde = Fde {
            offset: 0,
            pc: 0,
            encoding: 0x12,
        };
        assert_eq!(
            fde.addresses(&data, 0x1_0000).unwrap(),
            (0x1_8000, 0x1_8001)
        );
        fde.encoding = 0x1a;
        assert_eq!(fde.addresses(&data, 0x1_0000).unwrap(), (0x8000, 0x8001));
    }

    #[test]
    fn a_short_fde_cannot_read_into_the_next_record() {
        let mut data = vec![6, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        data.extend_from_slice(&[19, 0, 0, 0, 14, 0, 0, 0]);
        data.extend_from_slice(&[0; 15]);
        data.extend_from_slice(&[0; 4]);
        assert!(matches!(scan(&data), Err(error) if error.contains("truncated Mach-O FDE")));
    }
}

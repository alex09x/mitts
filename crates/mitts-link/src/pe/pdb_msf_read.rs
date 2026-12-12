/*
 * Mitts Link — PDB multistream reader
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u32_at, Result};

const MAGIC: &[u8] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";

pub(super) fn streams(data: &[u8], requested: &[usize]) -> Result<Vec<Option<Vec<u8>>>> {
    if data.get(..MAGIC.len()) != Some(MAGIC) {
        return Err("invalid PDB MSF signature".into());
    }
    let block = u32_at(data, 32)? as usize;
    if !(512..=32768).contains(&block) || !block.is_power_of_two() {
        return Err("invalid PDB block size".into());
    }
    let count = u32_at(data, 40)? as usize;
    if count
        .checked_mul(block)
        .is_none_or(|size| size > data.len())
    {
        return Err("truncated PDB blocks".into());
    }
    let dir_len = u32_at(data, 44)? as usize;
    if dir_len > data.len() {
        return Err("invalid PDB directory size".into());
    }
    let dir_count = dir_len.div_ceil(block);
    let map_block = u32_at(data, 52)? as usize;
    if map_block >= count || dir_count > block / 4 {
        return Err("unsupported PDB directory block map".into());
    }
    let map_at = map_block
        .checked_mul(block)
        .ok_or("PDB block map overflow")?;
    let mut directory = Vec::with_capacity(dir_len);
    for index in 0..dir_count {
        let page = u32_at(data, map_at + index * 4)? as usize;
        append_page(&mut directory, data, page, count, block, dir_len)?;
    }
    let stream_count = u32_at(&directory, 0)? as usize;
    let sizes_bytes = stream_count
        .checked_mul(4)
        .ok_or("PDB stream count overflow")?;
    range(4, sizes_bytes, directory.len())?;
    let mut cursor = 4 + sizes_bytes;
    let mut result = vec![None; requested.len()];
    for stream in 0..stream_count {
        let size = u32_at(&directory, 4 + stream * 4)?;
        if size == u32::MAX {
            continue;
        }
        let size = size as usize;
        if size > data.len() {
            return Err("invalid PDB stream size".into());
        }
        let pages = size.div_ceil(block);
        let page_bytes = pages
            .checked_mul(4)
            .ok_or("PDB stream page count overflow")?;
        range(cursor, page_bytes, directory.len())?;
        if let Some(slot) = requested.iter().position(|&wanted| wanted == stream) {
            let mut output = Vec::with_capacity(size);
            for index in 0..pages {
                let page = u32_at(&directory, cursor + index * 4)? as usize;
                append_page(&mut output, data, page, count, block, size)?;
            }
            result[slot] = Some(output);
        }
        cursor += page_bytes;
    }
    Ok(result)
}

fn append_page(
    out: &mut Vec<u8>,
    data: &[u8],
    page: usize,
    count: usize,
    block: usize,
    size: usize,
) -> Result<()> {
    if page >= count {
        return Err("PDB stream references an invalid block".into());
    }
    let start = page.checked_mul(block).ok_or("PDB page offset overflow")?;
    let length = (size - out.len()).min(block);
    out.extend_from_slice(&data[range(start, length, data.len())?]);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_requested_multiblock_streams_and_rejects_corruption() {
        let large = vec![42; 9000];
        let image = super::super::msf::build(&[None, Some(b"info"), Some(&large)]).unwrap();
        let streams = super::streams(&image, &[2, 1, 0]).unwrap();
        assert_eq!(streams[0].as_deref(), Some(large.as_slice()));
        assert_eq!(streams[1].as_deref(), Some(&b"info"[..]));
        assert_eq!(streams[2], None);
        assert!(super::streams(&image[..100], &[1]).is_err());
        let mut invalid = image;
        invalid[32..36].copy_from_slice(&3u32.to_le_bytes());
        assert!(super::streams(&invalid, &[1]).is_err());
    }
}

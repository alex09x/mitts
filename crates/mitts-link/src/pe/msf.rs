/*
 * Mitts Link — MSF 7 stream container for Windows debug information
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

const BLOCK: usize = 4096;
const MAGIC: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";

fn allocate(next: &mut usize) -> Result<u32> {
    while matches!(*next % BLOCK, 1 | 2) {
        *next = next.checked_add(1).ok_or("MSF block count overflows")?;
    }
    let block = u32::try_from(*next).map_err(|_| "MSF block count exceeds format limit")?;
    *next = next.checked_add(1).ok_or("MSF block count overflows")?;
    Ok(block)
}

fn pages(next: &mut usize, size: usize) -> Result<Vec<u32>> {
    let count = size
        .checked_add(BLOCK - 1)
        .ok_or("MSF stream size overflows")?
        / BLOCK;
    (0..count).map(|_| allocate(next)).collect()
}

fn copy_pages(output: &mut [u8], pages: &[u32], bytes: &[u8]) {
    for (&page, chunk) in pages.iter().zip(bytes.chunks(BLOCK)) {
        let at = page as usize * BLOCK;
        output[at..at + chunk.len()].copy_from_slice(chunk);
    }
}

pub(super) fn build(streams: &[Option<&[u8]>]) -> Result<Vec<u8>> {
    let count = u32::try_from(streams.len()).map_err(|_| "too many MSF streams")?;
    let mut next = 4usize; // superblock, two free maps, directory block map
    let mut sizes = Vec::with_capacity(streams.len());
    let mut stream_pages = Vec::with_capacity(streams.len());
    for stream in streams {
        match stream {
            None => {
                sizes.push(u32::MAX);
                stream_pages.push(Vec::new());
            }
            Some(data) => {
                let size =
                    u32::try_from(data.len()).map_err(|_| "MSF stream exceeds format limit")?;
                if size == u32::MAX {
                    return Err("MSF stream exceeds format limit".into());
                }
                sizes.push(size);
                stream_pages.push(pages(&mut next, data.len())?);
            }
        }
    }
    let mut directory = Vec::new();
    directory.extend(count.to_le_bytes());
    for size in sizes {
        directory.extend(size.to_le_bytes());
    }
    for stream in &stream_pages {
        for page in stream {
            directory.extend(page.to_le_bytes());
        }
    }
    let directory_size =
        u32::try_from(directory.len()).map_err(|_| "MSF directory exceeds format limit")?;
    let directory_pages = pages(&mut next, directory.len())?;
    if directory_pages.len() > BLOCK / 4 {
        return Err("MSF directory block map exceeds one block".into());
    }
    let total = next.checked_mul(BLOCK).ok_or("MSF file size overflows")?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(total)
        .map_err(|_| "cannot allocate MSF output")?;
    output.resize(total, 0);
    output[..MAGIC.len()].copy_from_slice(MAGIC);
    output[32..36].copy_from_slice(&(BLOCK as u32).to_le_bytes());
    output[36..40].copy_from_slice(&1u32.to_le_bytes());
    output[40..44].copy_from_slice(
        &u32::try_from(next)
            .map_err(|_| "MSF block count exceeds format limit")?
            .to_le_bytes(),
    );
    output[44..48].copy_from_slice(&directory_size.to_le_bytes());
    output[52..56].copy_from_slice(&3u32.to_le_bytes());
    for block in 0..next {
        if matches!(block % BLOCK, 1 | 2) {
            output[block * BLOCK..(block + 1) * BLOCK].fill(0xff);
        }
    }
    for block in 0..next {
        let map_index = (block / (BLOCK * 8)) * BLOCK;
        let byte = (block % (BLOCK * 8)) / 8;
        let bit = block % 8;
        for base in [1usize, 2] {
            let map = map_index + base;
            if map < next {
                output[map * BLOCK + byte] &= !(1 << bit);
            }
        }
    }
    for (index, page) in directory_pages.iter().enumerate() {
        let at = 3 * BLOCK + index * 4;
        output[at..at + 4].copy_from_slice(&page.to_le_bytes());
    }
    copy_pages(&mut output, &directory_pages, &directory);
    for (stream, pages) in streams.iter().zip(&stream_pages) {
        if let Some(data) = stream {
            copy_pages(&mut output, pages, data);
        }
    }
    Ok(output)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{build, BLOCK};
    use std::{fs, process::Command};

    #[test]
    fn llvm_reads_multiblock_streams_across_free_map_intervals() {
        let dir = std::env::temp_dir().join(format!("mitts-msf-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let data = (0..BLOCK * 4093 + 17)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let file = dir.join("test.pdb");
        let bytes = build(&[Some(b""), None, Some(b"small"), Some(&data)]).unwrap();
        fs::write(&file, &bytes).unwrap();
        let output = dir.join("stream.bin");
        let result = Command::new("llvm-pdbutil")
            .args(["export", "--stream=3"])
            .arg(format!("--out={}", output.display()))
            .arg(file)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(fs::read(output).unwrap(), data);
        assert_eq!(u32::from_le_bytes(bytes[52..56].try_into().unwrap()), 3);
        fs::remove_dir_all(dir).unwrap();
    }
}

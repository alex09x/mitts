/*
 * Mitts Build — native Windows PE and PDB identity check
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::Path};

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}
fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

pub(super) fn check(exe: &Path) {
    let pe = fs::read(exe).unwrap();
    assert_eq!(&pe[..2], b"MZ");
    let coff = u32_at(&pe, 0x3c) as usize + 4;
    let count = usize::from(u16_at(&pe, coff + 2));
    let optional = coff + 20;
    let section_table = optional + usize::from(u16_at(&pe, coff + 16));
    let debug_rva = u32_at(&pe, optional + 160);
    let debug_size = u32_at(&pe, optional + 164);
    assert!(debug_rva != 0 && debug_size >= 28);
    let directory = (0..count)
        .find_map(|index| {
            let section = section_table + index * 40;
            let rva = u32_at(&pe, section + 12);
            let size = u32_at(&pe, section + 16);
            (debug_rva >= rva && debug_rva - rva < size)
                .then(|| (u32_at(&pe, section + 20) + debug_rva - rva) as usize)
        })
        .expect("debug directory is not in a file-backed section");
    let entry = (0..debug_size as usize / 28)
        .map(|index| directory + 28 * index)
        .find(|&at| u32_at(&pe, at + 12) == 2)
        .expect("missing CodeView debug record");
    let size = u32_at(&pe, entry + 16) as usize;
    let at = u32_at(&pe, entry + 24) as usize;
    let record = &pe[at..at + size];
    assert!(record.len() >= 25 && &record[..4] == b"RSDS");
    let end = record[24..].iter().position(|&byte| byte == 0).unwrap() + 24;
    let pdb_name = std::str::from_utf8(&record[24..end]).unwrap();
    let pdb_path = exe.with_file_name(pdb_name);
    let pdb = fs::read(&pdb_path).unwrap_or_else(|error| panic!("{}: {error}", pdb_path.display()));
    let block_size = u32_at(&pdb, 32) as usize;
    let directory_size = u32_at(&pdb, 44) as usize;
    let block_map = u32_at(&pdb, 52) as usize * block_size;
    let directory_pages = directory_size.div_ceil(block_size);
    let mut stream_directory = Vec::new();
    for index in 0..directory_pages {
        let block = u32_at(&pdb, block_map + index * 4) as usize;
        stream_directory.extend_from_slice(&pdb[block * block_size..(block + 1) * block_size]);
    }
    stream_directory.truncate(directory_size);
    let streams = u32_at(&stream_directory, 0) as usize;
    assert!(streams > 1);
    let stream0 = u32_at(&stream_directory, 4);
    let info_size = u32_at(&stream_directory, 8) as usize;
    assert!(info_size >= 28 && block_size >= 28);
    let mut page_list = 4 + 4 * streams;
    if stream0 != u32::MAX {
        page_list += (stream0 as usize).div_ceil(block_size) * 4;
    }
    let info_block = u32_at(&stream_directory, page_list) as usize;
    let info = &pdb[info_block * block_size..info_block * block_size + 28];
    assert_eq!(&info[12..28], &record[4..20], "PE and PDB GUID differ");
    assert_eq!(
        u32_at(info, 8),
        u32_at(record, 20),
        "PE and PDB ages differ"
    );
}

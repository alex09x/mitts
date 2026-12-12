/*
 * Mitts Link — CodeView file-static filenames
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, u32_at, Result};
use std::collections::HashMap;

fn offsets(data: &[u8]) -> Result<Vec<usize>> {
    let mut found = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        let size = usize::from(u16_at(data, at)?);
        if size < 2 {
            return Err("invalid CodeView symbol record".into());
        }
        let record = range(at + 2, size, data.len())?;
        if u16_at(data, record.start)? == 0x1153 {
            range(at, 14, record.end)?;
            found.push(at + 8);
        }
        at = record.end;
    }
    Ok(found)
}

fn name_at(strings: &[u8], offset: u32) -> Result<&[u8]> {
    let tail = strings
        .get(offset as usize..)
        .ok_or("invalid CodeView file-static filename offset")?;
    let end = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated CodeView file-static filename")?;
    Ok(&tail[..end])
}

pub(super) fn names<'a>(data: &[u8], strings: &'a [u8]) -> Result<Vec<&'a [u8]>> {
    offsets(data)?
        .into_iter()
        .map(|at| name_at(strings, u32_at(data, at)?))
        .collect()
}

pub(super) fn rewrite(
    data: &mut [u8],
    strings: &[u8],
    names: &HashMap<Vec<u8>, u32>,
) -> Result<()> {
    for at in offsets(data)? {
        let name = name_at(strings, u32_at(data, at)?)?;
        let offset = names
            .get(name)
            .ok_or("file-static filename is missing from PDB names")?;
        data[at..at + 4].copy_from_slice(&offset.to_le_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{names, rewrite};
    use std::collections::HashMap;

    #[test]
    fn file_static_filename_is_translated_to_pdb_string_table() {
        let mut data = vec![14, 0, 0x53, 0x11, 0x74, 0, 0, 0, 1, 0, 0, 0, 0, 0, b'x', 0];
        let strings = b"\0source.c\0";
        assert_eq!(names(&data, strings).unwrap(), [&b"source.c"[..]]);
        rewrite(
            &mut data,
            strings,
            &HashMap::from([(b"source.c".to_vec(), 77)]),
        )
        .unwrap();
        assert_eq!(u32::from_le_bytes(data[8..12].try_into().unwrap()), 77);
        assert!(names(&data, strings).is_err());
    }

    #[test]
    fn writer_keeps_file_static_filename_in_global_names() {
        let record = [14, 0, 0x53, 0x11, 0x74, 0, 0, 0, 1, 0, 0, 0, 0, 0, b'x', 0];
        let strings = b"\0source.c\0";
        let mut section = 4u32.to_le_bytes().to_vec();
        section.extend_from_slice(&0xf1u32.to_le_bytes());
        section.extend_from_slice(&(record.len() as u32).to_le_bytes());
        section.extend_from_slice(&record);
        section.extend_from_slice(&0xf3u32.to_le_bytes());
        section.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        section.extend_from_slice(strings);
        while !section.len().is_multiple_of(4) {
            section.push(0);
        }
        let pdb = super::super::pdb_writer::build(
            &[super::super::pdb_writer::Input {
                name: "test",
                object: "test",
                symbols: vec![&section],
                types: None,
            }],
            [0; 16],
        )
        .unwrap();
        let streams = super::super::pdb_msf_read::streams(&pdb, &[5, 6]).unwrap();
        let names = streams[0].as_ref().unwrap();
        let module = streams[1].as_ref().unwrap();
        let offset = u32::from_le_bytes(module[12..16].try_into().unwrap()) as usize;
        assert_eq!(&names[12 + offset..12 + offset + 9], b"source.c\0");
        #[cfg(target_os = "linux")]
        {
            let path =
                std::env::temp_dir().join(format!("mitts-file-static-{}.pdb", std::process::id()));
            std::fs::write(&path, &pdb).unwrap();
            let dump = std::process::Command::new("llvm-pdbutil")
                .args(["dump", "--symbols"])
                .arg(&path)
                .output()
                .unwrap();
            std::fs::remove_file(path).unwrap();
            assert!(dump.status.success(), "{dump:?}");
            assert!(String::from_utf8_lossy(&dump.stdout).contains("S_FILESTATIC"));
        }
    }
}

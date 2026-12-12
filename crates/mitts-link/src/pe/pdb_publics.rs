/*
 * Mitts Link — PDB public symbol index
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::cmp::Ordering;

pub(super) struct Public<'a> {
    pub name: &'a [u8],
    pub section: u16,
    pub offset: u32,
    pub flags: u32,
}

pub(super) struct Streams {
    pub publics: Vec<u8>,
    pub records: Vec<u8>,
}

pub(super) fn add_to_layout(
    layout: &mut super::pdb_dbi_layout::Layout,
    symbols: &[Public<'_>],
    header_stream: u16,
) -> Result<Option<Streams>> {
    if symbols.is_empty() {
        return Ok(None);
    }
    let publics = header_stream
        .checked_add(1)
        .filter(|&n| n != u16::MAX)
        .ok_or("too many PDB streams")?;
    let records = header_stream
        .checked_add(2)
        .filter(|&n| n != u16::MAX)
        .ok_or("too many PDB streams")?;
    let streams = build(symbols)?;
    layout.publics = Some(publics);
    layout.symbols = Some(records);
    Ok(Some(streams))
}

pub(super) fn build(symbols: &[Public<'_>]) -> Result<Streams> {
    let mut ordered = symbols.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| a.name.cmp(b.name));
    let mut records = Vec::new();
    let mut offsets = Vec::with_capacity(ordered.len());
    for symbol in &ordered {
        if symbol.name.is_empty() || symbol.name.contains(&0) || symbol.section == 0 {
            return Err("invalid PDB public symbol".into());
        }
        let size = symbol
            .name
            .len()
            .checked_add(15)
            .and_then(|n| n.checked_add(3))
            .map(|n| n & !3)
            .ok_or("PDB public symbol is too large")?;
        let length = u16::try_from(size - 2).map_err(|_| "PDB public symbol is too large")?;
        offsets.push(u32::try_from(records.len()).map_err(|_| "PDB symbol records are too large")?);
        records.extend(length.to_le_bytes());
        records.extend(0x110eu16.to_le_bytes());
        records.extend(symbol.flags.to_le_bytes());
        records.extend(symbol.offset.to_le_bytes());
        records.extend(symbol.section.to_le_bytes());
        records.extend(symbol.name);
        records.resize(records.len() + (size - 14 - symbol.name.len()), 0);
    }
    let mut buckets = vec![Vec::<usize>::new(); 4096];
    for (index, symbol) in ordered.iter().enumerate() {
        buckets[(super::pdb_info::hash(symbol.name) % 4096) as usize].push(index);
    }
    let mut bitmap = [0u32; 129];
    let mut hash_records = Vec::new();
    let mut starts = Vec::new();
    for (bucket, indexes) in buckets.iter_mut().enumerate() {
        if indexes.is_empty() {
            continue;
        }
        indexes.sort_by(|&a, &b| {
            compare(ordered[a].name, ordered[b].name).then(offsets[a].cmp(&offsets[b]))
        });
        bitmap[bucket / 32] |= 1 << (bucket % 32);
        let start =
            u32::try_from(hash_records.len() / 8).map_err(|_| "PDB public index is too large")?;
        starts.push(
            start
                .checked_mul(12)
                .ok_or("PDB public index is too large")?,
        );
        for &index in indexes.iter() {
            hash_records.extend(
                offsets[index]
                    .checked_add(1)
                    .ok_or("PDB symbol offset overflows")?
                    .to_le_bytes(),
            );
            hash_records.extend(1u32.to_le_bytes());
        }
    }
    let mut hash = Vec::new();
    hash.extend(u32::MAX.to_le_bytes());
    hash.extend((0xeffe0000u32 + 19990810).to_le_bytes());
    hash.extend(
        u32::try_from(hash_records.len())
            .map_err(|_| "PDB public index is too large")?
            .to_le_bytes(),
    );
    let bucket_size = bitmap
        .len()
        .checked_mul(4)
        .and_then(|n| starts.len().checked_mul(4).and_then(|s| n.checked_add(s)))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("PDB public index is too large")?;
    hash.extend(bucket_size.to_le_bytes());
    hash.extend(hash_records);
    for word in bitmap {
        hash.extend(word.to_le_bytes());
    }
    for start in starts {
        hash.extend(start.to_le_bytes());
    }
    let mut address_order = (0..ordered.len()).collect::<Vec<_>>();
    address_order.sort_by(|&a, &b| {
        (ordered[a].section, ordered[a].offset, ordered[a].name).cmp(&(
            ordered[b].section,
            ordered[b].offset,
            ordered[b].name,
        ))
    });
    let mut publics = Vec::new();
    publics.extend(
        u32::try_from(hash.len())
            .map_err(|_| "PDB public index is too large")?
            .to_le_bytes(),
    );
    publics.extend(
        u32::try_from(
            address_order
                .len()
                .checked_mul(4)
                .ok_or("PDB address map is too large")?,
        )
        .map_err(|_| "PDB address map is too large")?
        .to_le_bytes(),
    );
    publics.extend([0u8; 20]);
    publics.extend(hash);
    for index in address_order {
        publics.extend(offsets[index].to_le_bytes());
    }
    Ok(Streams { publics, records })
}

fn compare(left: &[u8], right: &[u8]) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| {
        if left.is_ascii() && right.is_ascii() {
            left.iter()
                .map(u8::to_ascii_lowercase)
                .cmp(right.iter().map(u8::to_ascii_lowercase))
        } else {
            left.cmp(right)
        }
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::pe::{msf, pdb_dbi, pdb_dbi_layout, pdb_info, pdb_types};
    use std::{fs, process::Command};

    #[test]
    fn llvm_reads_publics_and_address_index() {
        let symbols = [
            Public {
                name: b"second",
                section: 1,
                offset: 0x20,
                flags: 3,
            },
            Public {
                name: b"first",
                section: 1,
                offset: 0x10,
                flags: 3,
            },
            Public {
                name: b"global_data",
                section: 2,
                offset: 4,
                flags: 0,
            },
        ];
        let public = build(&symbols).unwrap();
        let mut layout = pdb_dbi_layout::build(
            &[
                pdb_dbi_layout::Section {
                    size: 0x1000,
                    characteristics: 0x6000_0020,
                },
                pdb_dbi_layout::Section {
                    size: 0x1000,
                    characteristics: 0xc000_0040,
                },
            ],
            &[],
            0,
            7,
        )
        .unwrap();
        layout.publics = Some(5);
        layout.symbols = Some(6);
        let dbi = pdb_dbi::build_with_layout(&[], &layout).unwrap();
        let info = pdb_info::build([0x42; 16], 0, &[]).unwrap();
        let types = pdb_types::build(&[]).unwrap();
        let mut headers = vec![0u8; 80];
        headers[..5].copy_from_slice(b".text");
        headers[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        headers[12..16].copy_from_slice(&0x1000u32.to_le_bytes());
        headers[36..40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        headers[40..45].copy_from_slice(b".data");
        headers[48..52].copy_from_slice(&0x1000u32.to_le_bytes());
        headers[52..56].copy_from_slice(&0x2000u32.to_le_bytes());
        headers[76..80].copy_from_slice(&0xc000_0040u32.to_le_bytes());
        let pdb = msf::build(&[
            None,
            Some(&info),
            Some(&types),
            Some(&dbi),
            Some(&types),
            Some(&public.publics),
            Some(&public.records),
            Some(&headers),
        ])
        .unwrap();
        let path =
            std::env::temp_dir().join(format!("mitts-pdb-publics-{}.pdb", std::process::id()));
        fs::write(&path, pdb).unwrap();
        let output = Command::new("llvm-pdbutil")
            .args(["dump", "--publics", "--public-extras", "--gsi-records"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let dump = String::from_utf8_lossy(&output.stdout);
        for name in ["first", "second", "global_data"] {
            assert!(dump.contains(name), "missing {name}: {dump}");
        }
        assert!(build(&[Public {
            name: b"bad\0name",
            section: 1,
            offset: 0,
            flags: 0
        }])
        .is_err());
        fs::remove_file(path).unwrap();
    }
}

/*
 * Mitts Link — injected PDB source files
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::collections::HashMap;

pub(super) struct Source {
    pub name: String,
    pub normalized: String,
    pub data: Vec<u8>,
}

impl Source {
    pub fn new(name: String, data: Vec<u8>) -> Result<Self> {
        if name.is_empty() || name.contains('\0') {
            return Err("invalid injected PDB source name".into());
        }
        let normalized = name.to_ascii_lowercase().replace('/', "\\");
        Ok(Self {
            name,
            normalized,
            data,
        })
    }

    pub fn stream_name(&self) -> String {
        format!("/src/files/{}", self.normalized)
    }
}

// Source names are offsets in /names; the header block hashes their low 16 bits.
pub(super) fn header(sources: &[Source], names: &HashMap<Vec<u8>, u32>) -> Result<Vec<u8>> {
    if sources.is_empty() {
        return Err("PDB injected source table is empty".into());
    }
    let capacity = sources
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(2))
        .ok_or("too many PDB injected sources")?;
    let capacity_u32 = u32::try_from(capacity).map_err(|_| "too many PDB injected sources")?;
    let mut buckets: Vec<Option<usize>> = vec![None; capacity];
    for (index, source) in sources.iter().enumerate() {
        let key = *names
            .get(source.normalized.as_bytes())
            .ok_or("PDB injected source name is missing")?;
        let mut slot = usize::from(key as u16) % capacity;
        loop {
            match buckets[slot] {
                Some(previous) if sources[previous].normalized == source.normalized => {
                    return Err("duplicate injected PDB source name".into())
                }
                Some(_) => slot = (slot + 1) % capacity,
                None => {
                    buckets[slot] = Some(index);
                    break;
                }
            }
        }
    }
    let words = capacity
        .checked_add(31)
        .ok_or("PDB injected source table overflows")?
        / 32;
    let mut table = Vec::new();
    table.extend(
        u32::try_from(sources.len())
            .map_err(|_| "too many PDB injected sources")?
            .to_le_bytes(),
    );
    table.extend(capacity_u32.to_le_bytes());
    table.extend(
        u32::try_from(words)
            .map_err(|_| "PDB injected source table overflows")?
            .to_le_bytes(),
    );
    for word in 0..words {
        let mut bits = 0u32;
        for bit in 0..32 {
            if buckets.get(word * 32 + bit).is_some_and(Option::is_some) {
                bits |= 1 << bit;
            }
        }
        table.extend(bits.to_le_bytes());
    }
    table.extend(0u32.to_le_bytes()); // deleted buckets
    for index in buckets.into_iter().flatten() {
        let source = &sources[index];
        let original = *names
            .get(source.name.as_bytes())
            .ok_or("PDB injected source name is missing")?;
        let normalized = *names
            .get(source.normalized.as_bytes())
            .ok_or("PDB injected source name is missing")?;
        let file_size =
            u32::try_from(source.data.len()).map_err(|_| "PDB injected source is too large")?;
        table.extend(normalized.to_le_bytes());
        table.extend(40u32.to_le_bytes());
        table.extend(19980827u32.to_le_bytes());
        table.extend(jam_crc(&source.data).to_le_bytes());
        table.extend(file_size.to_le_bytes());
        table.extend(original.to_le_bytes());
        table.extend(1u32.to_le_bytes()); // empty object name in /names
        table.extend(normalized.to_le_bytes());
        table.extend([0u8; 12]); // compression, virtual flag, padding and reserved
    }
    let size = u32::try_from(
        table
            .len()
            .checked_add(64)
            .ok_or("PDB injected source table overflows")?,
    )
    .map_err(|_| "PDB injected source table overflows")?;
    let mut out = vec![0u8; 64];
    out[..4].copy_from_slice(&19980827u32.to_le_bytes());
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out.extend(table);
    Ok(out)
}

fn jam_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    crc
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::pe::{msf, pdb_dbi, pdb_info, pdb_names, pdb_types};
    use std::{fs, path::Path, process::Command};

    #[test]
    fn llvm_reads_injected_source_and_header_matches_lld() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-source-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let object = dir.join("sample.obj");
        let natvis = dir.join("visual.natvis");
        let content = b"<AutoVisualizer><Type Name=\"Item\"/></AutoVisualizer>\n";
        fs::write(&source, "int sample(void) { return 42; }\n").unwrap();
        fs::write(&natvis, content).unwrap();
        let output = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let sysroot = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        let version = Command::new("rustc").arg("-vV").output().unwrap();
        let version = String::from_utf8(version.stdout).unwrap();
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .unwrap();
        let lld = Path::new(std::str::from_utf8(&sysroot.stdout).unwrap().trim())
            .join("lib/rustlib")
            .join(host)
            .join("bin/rust-lld");
        let reference = dir.join("reference.pdb");
        let result = Command::new(lld)
            .args([
                "-flavor",
                "link",
                "/entry:sample",
                "/subsystem:console",
                "/nodefaultlib",
                "/debug",
            ])
            .arg(format!("/out:{}", dir.join("reference.exe").display()))
            .arg(format!("/pdb:{}", reference.display()))
            .arg(format!("/natvis:{}", natvis.display()))
            .arg(object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let source = Source::new(natvis.to_str().unwrap().to_owned(), content.to_vec()).unwrap();
        let (names_stream, offsets) =
            pdb_names::build(&[source.name.as_bytes(), source.normalized.as_bytes()]).unwrap();
        let names = [
            (source.name.as_bytes().to_vec(), offsets[0]),
            (source.normalized.as_bytes().to_vec(), offsets[1]),
        ]
        .into_iter()
        .collect::<HashMap<_, _>>();
        let header = header(std::slice::from_ref(&source), &names).unwrap();
        let reference_header = dir.join("reference-header");
        let result = Command::new("llvm-pdbutil")
            .args(["export", "--stream=/src/headerblock"])
            .arg(format!("--out={}", reference_header.display()))
            .arg(&reference)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let entry = |data: &[u8]| -> (u32, u32) {
            let read = |at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            let mut at = 72;
            let present = read(at) as usize;
            at += 4 + 4 * present;
            let deleted = read(at) as usize;
            at += 4 + 4 * deleted;
            at += 4; // hash-table key
            (read(at + 8), read(at + 12))
        };
        assert_eq!(entry(&header), entry(&fs::read(reference_header).unwrap()));
        let stream_name = source.stream_name();
        let info = pdb_info::build(
            [0x42; 16],
            0,
            &[
                (b"/names", 5),
                (b"/src/headerblock", 6),
                (stream_name.as_bytes(), 7),
            ],
        )
        .unwrap();
        let types = pdb_types::build(&[]).unwrap();
        let dbi = pdb_dbi::build(&[]).unwrap();
        let pdb = msf::build(&[
            None,
            Some(&info),
            Some(&types),
            Some(&dbi),
            Some(&types),
            Some(&names_stream),
            Some(&header),
            Some(&source.data),
        ])
        .unwrap();
        let path = dir.join("result.pdb");
        let extracted = dir.join("extracted.natvis");
        fs::write(&path, pdb).unwrap();
        let result = Command::new("llvm-pdbutil")
            .arg("export")
            .arg(format!("--stream={stream_name}"))
            .arg(format!("--out={}", extracted.display()))
            .arg(&path)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(fs::read(extracted).unwrap(), content);
        for candidate in [&reference, &path] {
            let result = Command::new("llvm-pdbutil")
                .args([
                    "pretty",
                    "--native",
                    "--injected-sources",
                    "--injected-source-content",
                ])
                .arg(candidate)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(
                String::from_utf8_lossy(&result.stdout).contains("AutoVisualizer"),
                "{result:?}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

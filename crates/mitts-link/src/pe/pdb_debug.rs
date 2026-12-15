/*
 * Mitts Link — PE CodeView debug directory
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn encode(
    guid: [u8; 16],
    path: &[u8],
    data_rva: u32,
    data_offset: u32,
) -> Result<([u8; 28], Vec<u8>)> {
    if path.is_empty() || path.contains(&0) {
        return Err("invalid PDB path in PE debug directory".into());
    }
    let length = path
        .len()
        .checked_add(25)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("PDB debug record is too large")?;
    data_rva
        .checked_add(length)
        .ok_or("PDB debug RVA overflows")?;
    data_offset
        .checked_add(length)
        .ok_or("PDB debug file offset overflows")?;
    let mut record = Vec::with_capacity(length as usize);
    record.extend(b"RSDS");
    record.extend(guid);
    record.extend(1u32.to_le_bytes());
    record.extend(path);
    record.push(0);
    let mut directory = [0u8; 28];
    directory[12..16].copy_from_slice(&2u32.to_le_bytes());
    directory[16..20].copy_from_slice(&length.to_le_bytes());
    directory[20..24].copy_from_slice(&data_rva.to_le_bytes());
    directory[24..28].copy_from_slice(&data_offset.to_le_bytes());
    Ok((directory, record))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn llvm_reads_codeview_directory_in_real_pe() {
        let dir = std::env::temp_dir().join(format!("mitts-pe-debug-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let object = dir.join("sample.obj");
        fs::write(&source, "int sample(void) { return 42; }\n").unwrap();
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
            .find_map(|s| s.strip_prefix("host: "))
            .unwrap();
        let lld = Path::new(std::str::from_utf8(&sysroot.stdout).unwrap().trim())
            .join("lib/rustlib")
            .join(host)
            .join("bin/rust-lld");
        let exe = dir.join("reference.exe");
        let output = Command::new(lld)
            .args([
                "-flavor",
                "link",
                "/entry:sample",
                "/subsystem:console",
                "/nodefaultlib",
                "/debug",
            ])
            .arg(format!("/out:{}", exe.display()))
            .arg(format!("/pdb:{}", dir.join("reference.pdb").display()))
            .arg(object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let mut pe = fs::read(&exe).unwrap();
        let read32 =
            |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let pe_offset = read32(&pe, 0x3c) as usize;
        let coff = pe_offset + 4;
        let section_count = u16::from_le_bytes(pe[coff + 2..coff + 4].try_into().unwrap()) as usize;
        let optional_size =
            u16::from_le_bytes(pe[coff + 16..coff + 18].try_into().unwrap()) as usize;
        let optional = coff + 20;
        let debug_rva = read32(&pe, optional + 160);
        let sections = optional + optional_size;
        let directory = (0..section_count)
            .find_map(|index| {
                let header = sections + index * 40;
                let rva = read32(&pe, header + 12);
                let length = read32(&pe, header + 8).max(read32(&pe, header + 16));
                (debug_rva >= rva && debug_rva < rva + length)
                    .then(|| (read32(&pe, header + 20) + debug_rva - rva) as usize)
            })
            .unwrap();
        assert_eq!(read32(&pe, directory + 12), 2);
        let old_size = read32(&pe, directory + 16) as usize;
        let data_rva = read32(&pe, directory + 20);
        let data_offset = read32(&pe, directory + 24);
        let (entry, data) = encode([0x42; 16], b"new.pdb", data_rva, data_offset).unwrap();
        assert!(data.len() <= old_size);
        pe[directory..directory + 28].copy_from_slice(&entry);
        pe[data_offset as usize..data_offset as usize + data.len()].copy_from_slice(&data);
        fs::write(&exe, pe).unwrap();
        let result = Command::new("llvm-readobj")
            .arg("--coff-debug-directory")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let dump = String::from_utf8_lossy(&result.stdout);
        assert!(
            dump.contains("new.pdb")
                && dump.contains("PDBGUID: (42 42 42")
                && dump.contains("PDBAge: 1"),
            "{dump}"
        );
        assert!(encode([0; 16], b"bad\0name", 1, 1).is_err());
        assert!(encode([0; 16], b"a", u32::MAX, 1).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

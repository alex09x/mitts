/*
 * Mitts Link — PDB type and item stream serialization
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn build(records: &[(u16, &[u8])]) -> Result<Vec<u8>> {
    let count = u32::try_from(records.len()).map_err(|_| "too many PDB type records")?;
    let end = 0x1000u32
        .checked_add(count)
        .ok_or("PDB type index overflows")?;
    let mut data = Vec::new();
    for &(kind, body) in records {
        let unpadded = body
            .len()
            .checked_add(4)
            .ok_or("PDB type record length overflows")?;
        let padding = (4 - unpadded % 4) % 4;
        let length = body
            .len()
            .checked_add(2 + padding)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or("PDB type record is too large")?;
        data.extend(length.to_le_bytes());
        data.extend(kind.to_le_bytes());
        data.extend(body);
        for value in (1..=padding).rev() {
            data.push(0xf0 + value as u8);
        }
    }
    let byte_count = u32::try_from(data.len()).map_err(|_| "PDB type stream is too large")?;
    let mut out = vec![0u8; 56];
    out[0..4].copy_from_slice(&20040203u32.to_le_bytes());
    out[4..8].copy_from_slice(&56u32.to_le_bytes());
    out[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
    out[12..16].copy_from_slice(&end.to_le_bytes());
    out[16..20].copy_from_slice(&byte_count.to_le_bytes());
    out[20..22].copy_from_slice(&u16::MAX.to_le_bytes());
    out[22..24].copy_from_slice(&u16::MAX.to_le_bytes());
    out[24..28].copy_from_slice(&4u32.to_le_bytes());
    out[28..32].copy_from_slice(&0x3ffffu32.to_le_bytes());
    out.extend(data);
    Ok(out)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::build;
    use crate::pe::codeview;
    use std::{fs, process::Command};

    #[test]
    fn llvm_reads_rebuilt_type_stream_in_a_real_pdb() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-types-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.c");
        let object = dir.join("source.obj");
        fs::write(&source, "int sample(int x) { return x + 42; }\n").unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let sysroot = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        let version = Command::new("rustc").arg("-vV").output().unwrap();
        assert!(sysroot.status.success() && version.status.success());
        let sysroot = String::from_utf8(sysroot.stdout).unwrap();
        let version = String::from_utf8(version.stdout).unwrap();
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .unwrap();
        let lld = std::path::Path::new(sysroot.trim())
            .join("lib/rustlib")
            .join(host)
            .join("bin/rust-lld");
        let pdb = dir.join("reference.pdb");
        let result = Command::new(lld)
            .args([
                "-flavor",
                "link",
                "/entry:sample",
                "/subsystem:console",
                "/nodefaultlib",
                "/debug",
            ])
            .arg(format!("/pdb:{}", pdb.display()))
            .arg(format!("/out:{}", dir.join("reference.exe").display()))
            .arg(object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let stream = dir.join("tpi.bin");
        let result = Command::new("llvm-pdbutil")
            .args(["export", "--stream=2"])
            .arg(format!("--out={}", stream.display()))
            .arg(&pdb)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let original = fs::read(stream).unwrap();
        let mut codeview = 4u32.to_le_bytes().to_vec();
        codeview.extend_from_slice(&original[56..]);
        let records = codeview::types(&codeview).unwrap();
        let rebuilt = build(&records).unwrap();
        assert_eq!(rebuilt.len(), original.len());
        let mut bytes = fs::read(&pdb).unwrap();
        let block = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
        let map = u32::from_le_bytes(bytes[52..56].try_into().unwrap()) as usize * block;
        let directory =
            u32::from_le_bytes(bytes[map..map + 4].try_into().unwrap()) as usize * block;
        let count =
            u32::from_le_bytes(bytes[directory..directory + 4].try_into().unwrap()) as usize;
        let mut cursor = directory + 4 + count * 4;
        for index in 0..2 {
            let at = directory + 4 + index * 4;
            let size = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            if size != u32::MAX {
                cursor += (size as usize).div_ceil(block) * 4;
            }
        }
        let type_block = u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().unwrap()) as usize;
        assert!(rebuilt.len() <= block);
        bytes[type_block * block..type_block * block + rebuilt.len()].copy_from_slice(&rebuilt);
        fs::write(&pdb, bytes).unwrap();
        let result = Command::new("llvm-pdbutil")
            .args(["dump", "--types"])
            .arg(&pdb)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("LF_PROCEDURE"));
        fs::remove_dir_all(dir).unwrap();
    }
}

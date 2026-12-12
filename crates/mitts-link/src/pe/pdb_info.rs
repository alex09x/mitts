/*
 * Mitts Link — PDB info and named stream map
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn hash(name: &[u8]) -> u32 {
    let mut value = 0u32;
    let (chunks, remainder) = name.as_chunks::<4>();
    for &chunk in chunks {
        value ^= u32::from_le_bytes(chunk);
    }
    if remainder.len() >= 2 {
        value ^= u32::from(u16::from_le_bytes([remainder[0], remainder[1]]));
    }
    if remainder.len() % 2 == 1 {
        value ^= u32::from(remainder[remainder.len() - 1]);
    }
    value |= 0x2020_2020;
    value ^= value >> 11;
    value ^ (value >> 16)
}

pub(super) fn build(guid: [u8; 16], signature: u32, names: &[(&[u8], u32)]) -> Result<Vec<u8>> {
    let count = u32::try_from(names.len()).map_err(|_| "too many PDB named streams")?;
    let capacity = names
        .len()
        .checked_mul(2)
        .and_then(|n| n.max(1).checked_next_power_of_two())
        .ok_or("PDB named stream table is too large")?;
    let capacity_u32 =
        u32::try_from(capacity).map_err(|_| "PDB named stream table is too large")?;
    let mut strings = Vec::new();
    let mut buckets = vec![None; capacity];
    for &(name, stream) in names {
        if name.is_empty() || name.contains(&0) {
            return Err("invalid PDB stream name".into());
        }
        let offset = u32::try_from(strings.len()).map_err(|_| "PDB stream names are too large")?;
        let mut slot = hash(name) as usize % capacity;
        loop {
            match buckets[slot] {
                None => {
                    buckets[slot] = Some((offset, stream, name));
                    break;
                }
                Some((_, _, old)) if old == name => return Err("duplicate PDB stream name".into()),
                Some(_) => slot = (slot + 1) % capacity,
            }
        }
        strings.extend(name);
        strings.push(0);
    }
    let string_size = u32::try_from(strings.len()).map_err(|_| "PDB stream names are too large")?;
    let mut out = Vec::new();
    out.extend(20000404u32.to_le_bytes());
    out.extend(signature.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend(guid);
    out.extend(string_size.to_le_bytes());
    out.extend(strings);
    out.extend(count.to_le_bytes());
    out.extend(capacity_u32.to_le_bytes());
    let words = capacity
        .checked_add(31)
        .ok_or("PDB named stream table is too large")?
        / 32;
    out.extend(
        u32::try_from(words)
            .map_err(|_| "PDB named stream table is too large")?
            .to_le_bytes(),
    );
    for word in 0..words {
        let mut bits = 0u32;
        for bit in 0..32 {
            if buckets.get(word * 32 + bit).is_some_and(Option::is_some) {
                bits |= 1 << bit;
            }
        }
        out.extend(bits.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes()); // deleted-bucket bit vector
    for (offset, stream, _) in buckets.into_iter().flatten() {
        out.extend(offset.to_le_bytes());
        out.extend(stream.to_le_bytes());
    }
    Ok(out)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::build;
    use crate::pe::{msf, pdb_names};
    use std::{fs, process::Command};

    #[test]
    fn llvm_resolves_named_streams_from_the_info_stream() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-info-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.c");
        let object = dir.join("source.obj");
        fs::write(&source, "int sample(void) { return 42; }\n").unwrap();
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
        assert!(sysroot.status.success(), "{sysroot:?}");
        let sysroot = String::from_utf8(sysroot.stdout).unwrap();
        let version = Command::new("rustc").arg("-vV").output().unwrap();
        assert!(version.status.success(), "{version:?}");
        let version = String::from_utf8(version.stdout).unwrap();
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .unwrap();
        let lld = std::path::Path::new(sysroot.trim())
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
            .arg(format!("/pdb:{}", reference.display()))
            .arg(format!("/out:{}", dir.join("reference.exe").display()))
            .arg(object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let listing = Command::new("llvm-pdbutil")
            .args(["dump", "--named-streams"])
            .arg(&reference)
            .output()
            .unwrap();
        assert!(listing.status.success(), "{listing:?}");
        let listing = String::from_utf8(listing.stdout).unwrap();
        let lines = listing.lines().map(str::trim).collect::<Vec<_>>();
        let index = |name: &str| -> u32 {
            let position = lines.iter().position(|line| *line == name).unwrap();
            lines[position + 1]
                .strip_prefix("Index: ")
                .unwrap()
                .parse()
                .unwrap()
        };
        let reference_bytes = fs::read(&reference).unwrap();
        let block = u32::from_le_bytes(reference_bytes[32..36].try_into().unwrap()) as usize;
        let map = u32::from_le_bytes(reference_bytes[52..56].try_into().unwrap()) as usize * block;
        let directory =
            u32::from_le_bytes(reference_bytes[map..map + 4].try_into().unwrap()) as usize * block;
        let count = u32::from_le_bytes(
            reference_bytes[directory..directory + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        let mut streams = Vec::new();
        for stream in 0..count {
            let path = dir.join(format!("stream-{stream}"));
            let result = Command::new("llvm-pdbutil")
                .arg("export")
                .arg(format!("--stream={stream}"))
                .arg(format!("--out={}", path.display()))
                .arg(&reference)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            streams.push(fs::read(path).unwrap());
        }
        let info = build(
            [0x42; 16],
            0x12345678,
            &[
                (b"/names", index("/names")),
                (b"/LinkInfo", index("/LinkInfo")),
                (b"/mitts-one", count as u32),
                (b"/mitts-two", count as u32 + 1),
            ],
        )
        .unwrap();
        let (names, offsets) =
            pdb_names::build(&[b"src/main.rs", b"dir/util.rs", b"src/main.rs"]).unwrap();
        assert_eq!(offsets[0], offsets[2]);
        streams[index("/names") as usize] = names;
        streams[1] = info;
        streams.push(b"first".to_vec());
        streams.push(b"second".to_vec());
        let pdb = msf::build(
            &streams
                .iter()
                .map(|stream| Some(stream.as_slice()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let file = dir.join("test.pdb");
        fs::write(&file, pdb).unwrap();
        for (name, expected) in [
            ("/mitts-one", b"first".as_slice()),
            ("/mitts-two", b"second".as_slice()),
        ] {
            let output = dir.join("out.bin");
            let result = Command::new("llvm-pdbutil")
                .arg("export")
                .arg(format!("--stream={name}"))
                .arg(format!("--out={}", output.display()))
                .arg(&file)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(fs::read(output).unwrap(), expected);
        }
        let result = Command::new("llvm-pdbutil")
            .args(["dump", "--string-table"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let listing = String::from_utf8_lossy(&result.stdout);
        assert!(
            listing.contains("src/main.rs") && listing.contains("dir/util.rs"),
            "{listing}"
        );
        assert!(build([0; 16], 0, &[(b"a", 1), (b"a", 2)]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

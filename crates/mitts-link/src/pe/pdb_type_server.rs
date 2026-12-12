/*
 * Mitts Link — CodeView type-server diagnostics
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) struct Server {
    pub types: Vec<(u16, Vec<u8>)>,
    pub items: Vec<(u16, Vec<u8>)>,
    pub marker: [u8; 24],
}

pub(super) fn load(body: &[u8]) -> Result<Server> {
    let raw = body
        .get(20..)
        .ok_or("truncated CodeView type-server record")?;
    let end = raw
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated CodeView type-server path")?;
    let path =
        std::str::from_utf8(&raw[..end]).map_err(|_| "non-UTF-8 CodeView type-server path")?;
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .ok_or("empty CodeView type-server name")?;
    let mut candidates = vec![
        std::path::PathBuf::from(path),
        std::path::PathBuf::from(name),
    ];
    if let Some(value) = std::env::var_os("LIB") {
        candidates.extend(std::env::split_paths(&value).map(|dir| dir.join(name)));
    }
    let mut data = None;
    for candidate in candidates {
        match std::fs::read(&candidate) {
            Ok(bytes) => {
                data = Some(bytes);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot read type server {name}: {error}")),
        }
    }
    let data = data.ok_or_else(|| format!("CodeView type server {name} not found"))?;
    let mut streams = super::pdb_msf_read::streams(&data, &[1, 2, 4])?.into_iter();
    let info = streams
        .next()
        .flatten()
        .ok_or("PDB type server lacks information stream")?;
    if info.get(12..28) != body.get(..16) {
        return Err(format!("CodeView type server {name} has a different GUID"));
    }
    let types = records(
        &streams
            .next()
            .flatten()
            .ok_or("PDB type server lacks TPI stream")?,
    )?;
    let items = match streams.next().flatten() {
        Some(bytes) => records(&bytes)?,
        None => Vec::new(),
    };
    let count = u32::try_from(types.len()).map_err(|_| "too many type-server records")?;
    let mut marker = [0; 24];
    marker[..20].copy_from_slice(&body[..20]);
    marker[20..].copy_from_slice(&count.to_le_bytes());
    Ok(Server {
        types,
        items,
        marker,
    })
}

fn records(data: &[u8]) -> Result<Vec<(u16, Vec<u8>)>> {
    use crate::bytes::{range, u16_at, u32_at};
    let start = u32_at(data, 4)? as usize;
    let first = u32_at(data, 8)?;
    let last = u32_at(data, 12)?;
    let length = u32_at(data, 16)? as usize;
    if first != 0x1000 || last < first || start < 56 {
        return Err("invalid PDB type stream header".into());
    }
    let bounds = range(start, length, data.len())?;
    let mut at = bounds.start;
    let mut output = Vec::new();
    while at < bounds.end {
        let size = usize::from(u16_at(data, at)?);
        if size < 2 {
            return Err("invalid PDB type record".into());
        }
        let entry = range(at + 2, size, bounds.end)?;
        let kind = u16_at(data, entry.start)?;
        if kind == 0xfffe {
            return Err("unsupported PDB type record 0xfffe".into());
        }
        output.push((kind, data[entry.start + 2..entry.end].to_vec()));
        at = entry.end;
    }
    if output.len() != (last - first) as usize {
        return Err("PDB type record count mismatch".into());
    }
    Ok(output)
}

pub(super) fn unsupported(body: &[u8]) -> Result<String> {
    let path = body
        .get(20..)
        .ok_or("truncated CodeView type-server record")?;
    let end = path
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("unterminated CodeView type-server path")?;
    let path =
        std::str::from_utf8(&path[..end]).map_err(|_| "non-UTF-8 CodeView type-server path")?;
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .ok_or("empty CodeView type-server name")?;
    let available = std::path::Path::new(path).is_file();
    let in_lib = std::env::var_os("LIB")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .any(|directory| directory.join(name).is_file());
    Ok(format!(
        "unsupported CodeView type server {name} (embedded path exists: {available}; LIB search found: {in_lib})"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_only_type_server_filename() {
        let mut body = vec![0; 20];
        body.extend_from_slice(b"Z:\\private\\unavailable.pdb\0");
        let message = super::unsupported(&body).unwrap();
        assert!(message.contains("unavailable.pdb"));
        assert!(!message.contains("private"));
        assert!(super::unsupported(&body[..20]).is_err());
    }

    #[test]
    fn loads_type_server_and_merges_separate_type_and_item_indices() {
        use super::super::{msf, pdb_msf_read, pdb_types, pdb_writer};
        let dir = std::env::temp_dir().join(format!("mitts-pdb-server-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.pdb");
        let guid = [0x42; 16];
        let mut info = vec![0; 28];
        info[12..28].copy_from_slice(&guid);
        let procedure = [0u8; 12];
        let function = [0, 0, 0, 0, 0, 0x10, 0, 0, b'f', 0];
        let tpi = pdb_types::build(&[(0x1008, &procedure)]).unwrap();
        let ipi = pdb_types::build(&[(0x1601, &function)]).unwrap();
        let pdb = msf::build(&[None, Some(&info), Some(&tpi), None, Some(&ipi)]).unwrap();
        std::fs::write(&path, pdb).unwrap();
        let mut descriptor = guid.to_vec();
        descriptor.extend_from_slice(&1u32.to_le_bytes());
        descriptor.extend_from_slice(path.to_str().unwrap().as_bytes());
        descriptor.push(0);
        let server = super::load(&descriptor).unwrap();
        assert_eq!(server.types.len(), 1);
        assert_eq!(server.items.len(), 1);
        let encoded = pdb_types::build(&[(0x1515, &descriptor)]).unwrap();
        let mut object_types = 4u32.to_le_bytes().to_vec();
        object_types.extend_from_slice(&encoded[56..]);
        let mut symbol = vec![0u8; 35];
        symbol[24..28].copy_from_slice(&0x1000u32.to_le_bytes());
        symbol.extend_from_slice(b"foo\0");
        let mut payload = Vec::new();
        payload.extend_from_slice(&42u16.to_le_bytes());
        payload.extend_from_slice(&0x1147u16.to_le_bytes());
        payload.extend_from_slice(&symbol);
        payload.push(0);
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&0x114fu16.to_le_bytes());
        let mut debug = 4u32.to_le_bytes().to_vec();
        debug.extend_from_slice(&0xf1u32.to_le_bytes());
        debug.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        debug.extend_from_slice(&payload);
        let output = pdb_writer::build(
            &[
                pdb_writer::Input {
                    name: "first",
                    object: "first",
                    symbols: vec![&debug],
                    types: Some(&object_types),
                },
                pdb_writer::Input {
                    name: "second",
                    object: "second",
                    symbols: vec![&debug],
                    types: Some(&object_types),
                },
            ],
            [7; 16],
        )
        .unwrap();
        let streams = pdb_msf_read::streams(&output, &[2, 4, 6, 7]).unwrap();
        let types = super::records(streams[0].as_ref().unwrap()).unwrap();
        let items = super::records(streams[1].as_ref().unwrap()).unwrap();
        assert_eq!(types.len(), 1);
        assert_eq!(items.len(), 1);
        assert_eq!(
            u32::from_le_bytes(items[0].1[4..8].try_into().unwrap()),
            0x1000
        );
        let symbols = streams[2].as_ref().unwrap();
        assert_eq!(
            u16::from_le_bytes(symbols[6..8].try_into().unwrap()),
            0x1110
        );
        assert_eq!(
            u32::from_le_bytes(symbols[32..36].try_into().unwrap()),
            0x1000
        );
        let second = streams[3].as_ref().unwrap();
        assert_eq!(
            u32::from_le_bytes(second[32..36].try_into().unwrap()),
            0x1000
        );
        #[cfg(target_os = "linux")]
        {
            let merged_path = dir.join("merged.pdb");
            std::fs::write(&merged_path, &output).unwrap();
            let dump = std::process::Command::new("llvm-pdbutil")
                .args(["dump", "--types", "--ids", "--symbols"])
                .arg(&merged_path)
                .output()
                .unwrap();
            assert!(dump.status.success(), "{dump:?}");
            let report = String::from_utf8_lossy(&dump.stdout);
            assert!(
                report.contains("LF_PROCEDURE")
                    && report.contains("LF_FUNC_ID")
                    && report.contains("S_GPROC32"),
                "{report}"
            );
        }
        descriptor[0] ^= 1;
        assert!(matches!(super::load(&descriptor), Err(error) if error.contains("different GUID")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

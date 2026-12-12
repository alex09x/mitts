/*
 * Mitts Link — PDB debug information stream
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) struct Module<'a> {
    pub name: &'a str,
    pub object: &'a str,
    pub stream: u16,
    pub symbol_bytes: u32,
    pub c13_bytes: u32,
    pub sources: &'a [&'a str],
}

pub(super) fn build(modules: &[Module<'_>]) -> Result<Vec<u8>> {
    build_with_layout(modules, &super::pdb_dbi_layout::Layout::default())
}

pub(super) fn build_with_layout(
    modules: &[Module<'_>],
    layout: &super::pdb_dbi_layout::Layout,
) -> Result<Vec<u8>> {
    let count = u16::try_from(modules.len()).map_err(|_| "too many PDB modules")?;
    let mut module_info = Vec::new();
    let mut source_count = 0usize;
    if !layout.first_contributions.is_empty() && layout.first_contributions.len() != modules.len() {
        return Err("PDB module contribution count does not match modules".into());
    }
    for (index, module) in modules.iter().enumerate() {
        if module.name.contains('\0')
            || module.object.contains('\0')
            || module.sources.iter().any(|name| name.contains('\0'))
        {
            return Err("PDB module names must not contain NUL".into());
        }
        let files = u16::try_from(module.sources.len())
            .map_err(|_| "too many PDB source files in a module")?;
        source_count = source_count
            .checked_add(module.sources.len())
            .ok_or("PDB source file count overflows")?;
        module_info.extend(0u32.to_le_bytes());
        module_info.extend(
            layout
                .first_contributions
                .get(index)
                .and_then(|part| *part)
                .unwrap_or([0u8; 28]),
        );
        module_info.extend(0u16.to_le_bytes());
        module_info.extend(module.stream.to_le_bytes());
        module_info.extend(module.symbol_bytes.to_le_bytes());
        module_info.extend(0u32.to_le_bytes());
        module_info.extend(module.c13_bytes.to_le_bytes());
        module_info.extend(files.to_le_bytes());
        module_info.extend([0u8; 14]);
        module_info.extend(module.name.as_bytes());
        module_info.push(0);
        module_info.extend(module.object.as_bytes());
        module_info.push(0);
        while module_info.len() % 4 != 0 {
            module_info.push(0);
        }
    }
    let module_size =
        i32::try_from(module_info.len()).map_err(|_| "PDB module info is too large")?;
    let mut file_info = Vec::new();
    file_info.extend(count.to_le_bytes());
    file_info.extend(
        u16::try_from(source_count)
            .unwrap_or(u16::MAX)
            .to_le_bytes(),
    );
    for index in 0..count {
        file_info.extend(index.to_le_bytes());
    }
    for module in modules {
        file_info.extend(u16::try_from(module.sources.len()).unwrap().to_le_bytes());
    }
    let mut names = Vec::new();
    for name in modules.iter().flat_map(|module| module.sources.iter()) {
        file_info.extend(
            u32::try_from(names.len())
                .map_err(|_| "PDB source names are too large")?
                .to_le_bytes(),
        );
        names.extend(name.as_bytes());
        names.push(0);
    }
    file_info.extend(names);
    while file_info.len() % 4 != 0 {
        file_info.push(0);
    }
    let file_size = i32::try_from(file_info.len()).map_err(|_| "PDB file info is too large")?;
    let (ec_names, _) = super::pdb_names::build(&[])?;
    let ec_size = i32::try_from(ec_names.len()).map_err(|_| "PDB EC names are too large")?;

    let mut dbi = Vec::new();
    dbi.extend((-1i32).to_le_bytes());
    dbi.extend(19990903u32.to_le_bytes());
    dbi.extend(1u32.to_le_bytes());
    dbi.extend(u16::MAX.to_le_bytes()); // global symbols
    dbi.extend(0u16.to_le_bytes());
    dbi.extend(layout.publics.unwrap_or(u16::MAX).to_le_bytes());
    dbi.extend(0u16.to_le_bytes());
    dbi.extend(layout.symbols.unwrap_or(u16::MAX).to_le_bytes());
    dbi.extend(0u16.to_le_bytes());
    dbi.extend(module_size.to_le_bytes());
    let contrib_size =
        i32::try_from(layout.contributions.len()).map_err(|_| "PDB contributions are too large")?;
    let map_size =
        i32::try_from(layout.section_map.len()).map_err(|_| "PDB section map is too large")?;
    let debug_size =
        i32::try_from(layout.debug_headers.len()).map_err(|_| "PDB debug headers are too large")?;
    dbi.extend(contrib_size.to_le_bytes());
    dbi.extend(map_size.to_le_bytes());
    dbi.extend(file_size.to_le_bytes());
    dbi.extend(0i32.to_le_bytes()); // type server map
    dbi.extend(0u32.to_le_bytes()); // MFC type server
    dbi.extend(debug_size.to_le_bytes());
    dbi.extend(ec_size.to_le_bytes()); // edit-and-continue names
    dbi.extend(0u16.to_le_bytes());
    dbi.extend(0x8664u16.to_le_bytes());
    dbi.extend(0u32.to_le_bytes());
    dbi.extend(module_info);
    dbi.extend(&layout.contributions);
    dbi.extend(&layout.section_map);
    dbi.extend(file_info);
    dbi.extend(ec_names);
    dbi.extend(&layout.debug_headers);
    Ok(dbi)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::pe::msf;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn llvm_reads_module_descriptors_in_real_pdb() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-dbi-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let object = dir.join("sample.obj");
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
        let host = Command::new("rustc").arg("-vV").output().unwrap();
        let host = String::from_utf8(host.stdout).unwrap();
        let host = host.lines().find_map(|s| s.strip_prefix("host: ")).unwrap();
        let sysroot = std::str::from_utf8(&sysroot.stdout).unwrap().trim();
        let lld = Path::new(sysroot)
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
        let data = fs::read(&reference).unwrap();
        let block = u32::from_le_bytes(data[32..36].try_into().unwrap()) as usize;
        let map = u32::from_le_bytes(data[52..56].try_into().unwrap()) as usize * block;
        let directory = u32::from_le_bytes(data[map..map + 4].try_into().unwrap()) as usize * block;
        let count = u32::from_le_bytes(data[directory..directory + 4].try_into().unwrap()) as usize;
        let mut streams = Vec::new();
        for index in 0..count {
            let path = dir.join(format!("stream-{index}"));
            let result = Command::new("llvm-pdbutil")
                .arg("export")
                .arg(format!("--stream={index}"))
                .arg(format!("--out={}", path.display()))
                .arg(&reference)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            streams.push(fs::read(path).unwrap());
        }
        let module_stream = u16::try_from(streams.len()).unwrap();
        let header_stream = module_stream + 1;
        let section = super::super::pdb_dbi_layout::Section {
            size: 0x1000,
            characteristics: 0x6000_0020,
        };
        let contribution = super::super::pdb_dbi_layout::Contribution {
            section: 1,
            offset: 0x20,
            size: 0x30,
            characteristics: 0x6000_0020,
            module: 0,
        };
        let layout =
            super::super::pdb_dbi_layout::build(&[section], &[contribution], 1, header_stream)
                .unwrap();
        let dbi = build_with_layout(
            &[Module {
                name: "mitts-module",
                object: "mitts-object.obj",
                stream: module_stream,
                symbol_bytes: 4,
                c13_bytes: 0,
                sources: &["src/main.rs", "src/helper.rs"],
            }],
            &layout,
        )
        .unwrap();
        streams[3] = dbi;
        streams.push([4u32.to_le_bytes(), 0u32.to_le_bytes()].concat());
        let mut header = vec![0u8; 40];
        header[..5].copy_from_slice(b".text");
        header[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        header[12..16].copy_from_slice(&0x1000u32.to_le_bytes());
        header[36..40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        streams.push(header);
        let pdb = msf::build(
            &streams
                .iter()
                .map(|stream| Some(stream.as_slice()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let path = dir.join("result.pdb");
        fs::write(&path, pdb).unwrap();
        let output = Command::new("llvm-pdbutil")
            .args(["dump", "--modules", "--section-contribs"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("mitts-object.obj"));
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("SC[???]"),
            "{output:?}"
        );
        let sections = Command::new("llvm-pdbutil")
            .args([
                "dump",
                "--section-contribs",
                "--section-map",
                "--section-headers",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            sections.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&sections.stdout),
            String::from_utf8_lossy(&sections.stderr)
        );
        let section_dump = String::from_utf8_lossy(&sections.stdout);
        assert!(
            section_dump.contains("SC[.text]")
                && section_dump.contains("mod = 0")
                && section_dump.contains("size = 48"),
            "{section_dump}"
        );
        let files = Command::new("llvm-pdbutil")
            .args(["dump", "--files"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(files.status.success(), "{files:?}");
        let files = String::from_utf8_lossy(&files.stdout);
        assert!(
            files.contains("src/main.rs") && files.contains("src/helper.rs"),
            "{files}"
        );
        let too_large = super::super::pdb_dbi_layout::Contribution {
            section: 1,
            offset: 0xff0,
            size: 0x20,
            characteristics: 0x6000_0020,
            module: 0,
        };
        assert!(super::super::pdb_dbi_layout::build(
            &[super::super::pdb_dbi_layout::Section {
                size: 0x1000,
                characteristics: 0x6000_0020
            }],
            &[too_large],
            1,
            header_stream,
        )
        .is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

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

// Section contributions are not present yet; this is not used for PDB output.
pub(super) fn build(modules: &[Module<'_>]) -> Result<Vec<u8>> {
    let count = u16::try_from(modules.len()).map_err(|_| "too many PDB modules")?;
    let mut module_info = Vec::new();
    let mut source_count = 0usize;
    for module in modules {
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
        module_info.extend([0u8; 32]);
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
    for _ in 0..3 {
        dbi.extend(u16::MAX.to_le_bytes());
        dbi.extend(0u16.to_le_bytes());
    }
    dbi.extend(module_size.to_le_bytes());
    dbi.extend(0i32.to_le_bytes()); // section contributions
    dbi.extend(4i32.to_le_bytes()); // empty section map header
    dbi.extend(file_size.to_le_bytes());
    dbi.extend(0i32.to_le_bytes()); // type server map
    dbi.extend(0u32.to_le_bytes()); // MFC type server
    dbi.extend(0i32.to_le_bytes()); // optional debug header
    dbi.extend(ec_size.to_le_bytes()); // edit-and-continue names
    dbi.extend(0u16.to_le_bytes());
    dbi.extend(0x8664u16.to_le_bytes());
    dbi.extend(0u32.to_le_bytes());
    dbi.extend(module_info);
    dbi.extend(0u32.to_le_bytes());
    dbi.extend(file_info);
    dbi.extend(ec_names);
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
        let dbi = build(&[Module {
            name: "mitts-module",
            object: "mitts-object.obj",
            stream: module_stream,
            symbol_bytes: 4,
            c13_bytes: 0,
            sources: &["src/main.rs", "src/helper.rs"],
        }])
        .unwrap();
        streams[3] = dbi;
        streams.push([4u32.to_le_bytes(), 0u32.to_le_bytes()].concat());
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
            .args(["dump", "--modules"])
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
        fs::remove_dir_all(dir).unwrap();
    }
}

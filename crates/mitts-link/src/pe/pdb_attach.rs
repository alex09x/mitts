/*
 * Mitts Link — attach PDB debug data to a PE image
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::pdb_image;
use crate::bytes::{range, u16_at, u32_at, Result};

// The PE must have room for one more section header. PDB generation happens
// entirely in memory, so an unsupported debug record cannot publish an image.
pub(super) fn attach(
    image: &mut Vec<u8>,
    input: &pdb_image::Input<'_, '_>,
    path: &[u8],
) -> Result<Vec<u8>> {
    super::pdb_debug::encode([0; 16], path, 0, 0)?;
    if image.get(..2) != Some(b"MZ") {
        return Err("invalid PE image".into());
    }
    let pe = usize::try_from(u32_at(image, 0x3c)?).map_err(|_| "PE offset overflows")?;
    if image.get(pe..pe.checked_add(4).ok_or("PE offset overflows")?) != Some(b"PE\0\0") {
        return Err("invalid PE signature".into());
    }
    let coff = pe.checked_add(4).ok_or("PE offset overflows")?;
    let count = usize::from(u16_at(image, coff + 2)?);
    if count >= 96 {
        return Err("PE output cannot add a debug section beyond 96 sections".into());
    }
    let optional_size = usize::from(u16_at(image, coff + 16)?);
    let optional = coff.checked_add(20).ok_or("PE offset overflows")?;
    range(optional, optional_size, image.len())?;
    if optional_size < 168
        || u16_at(image, optional)? != 0x20b
        || u32_at(image, optional + 108)? <= 6
    {
        return Err("unsupported PE optional header".into());
    }
    if u32_at(image, optional + 160)? != 0 || u32_at(image, optional + 164)? != 0 {
        return Err("PE image already has a debug directory".into());
    }
    let headers = optional
        .checked_add(optional_size)
        .ok_or("PE offset overflows")?;
    let new_header = headers
        .checked_add(count.checked_mul(40).ok_or("PE section table overflows")?)
        .ok_or("PE section table overflows")?;
    let end_header = new_header
        .checked_add(40)
        .ok_or("PE section table overflows")?;
    let header_size =
        usize::try_from(u32_at(image, optional + 60)?).map_err(|_| "PE header size overflows")?;
    if end_header > header_size || end_header > image.len() {
        return Err("PE image has no room for a debug section header".into());
    }
    for index in 0..count {
        let at = headers + index * 40;
        range(at, 40, image.len())?;
        let raw_size = u32_at(image, at + 16)?;
        let raw = u32_at(image, at + 20)?;
        if raw_size != 0 && usize::try_from(raw).map_err(|_| "PE offset overflows")? < end_header {
            return Err("PE debug section header overlaps existing data".into());
        }
    }
    let section_alignment = u32_at(image, optional + 32)?;
    let file_alignment = u32_at(image, optional + 36)?;
    if !section_alignment.is_power_of_two() || !file_alignment.is_power_of_two() {
        return Err("invalid PE alignment".into());
    }
    let size = path
        .len()
        .checked_add(53)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("PE debug section is too large")?;
    let raw_size = align(size, file_alignment)?;
    let raw = align(
        u32::try_from(image.len()).map_err(|_| "PE file is too large")?,
        file_alignment,
    )?;
    let rva = align(u32_at(image, optional + 56)?, section_alignment)?;
    let image_size = align(
        rva.checked_add(size).ok_or("PE image size overflows")?,
        section_alignment,
    )?;
    let end_file = raw.checked_add(raw_size).ok_or("PE file size overflows")?;
    if end_file > 512 * 1024 * 1024 {
        return Err("PE output exceeds 512 MiB".into());
    }
    let count = u16::try_from(count.checked_add(1).ok_or("PE section count overflows")?)
        .map_err(|_| "too many PE sections")?;
    image.resize(end_file as usize, 0);
    image[coff + 2..coff + 4].copy_from_slice(&count.to_le_bytes());
    image[optional + 56..optional + 60].copy_from_slice(&image_size.to_le_bytes());
    image[optional + 160..optional + 164].copy_from_slice(&rva.to_le_bytes());
    image[optional + 164..optional + 168].copy_from_slice(&28u32.to_le_bytes());
    let header = &mut image[new_header..end_header];
    header.fill(0);
    header[..6].copy_from_slice(b".debug");
    header[8..12].copy_from_slice(&size.to_le_bytes());
    header[12..16].copy_from_slice(&rva.to_le_bytes());
    header[16..20].copy_from_slice(&raw_size.to_le_bytes());
    header[20..24].copy_from_slice(&raw.to_le_bytes());
    header[36..40].copy_from_slice(&0x4200_0040u32.to_le_bytes());
    let section_headers = &image[headers..end_header];
    let context = pdb_image::Input {
        section_headers,
        ..*input
    };
    let result = pdb_image::build(
        &context,
        path,
        image,
        rva.checked_add(28).ok_or("PE debug RVA overflows")?,
        raw.checked_add(28).ok_or("PE debug offset overflows")?,
    )?;
    image[raw as usize..raw as usize + 28].copy_from_slice(&result.directory);
    image[raw as usize + 28..raw as usize + 28 + result.codeview.len()]
        .copy_from_slice(&result.codeview);
    Ok(result.pdb)
}

fn align(value: u32, alignment: u32) -> Result<u32> {
    value
        .checked_add(alignment - 1)
        .map(|n| n & !(alignment - 1))
        .ok_or_else(|| "PE alignment overflows".into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{
        coff::Object,
        pe::{comdat, config::ImageConfig, entry, image as pe_image, imports, segments},
    };
    use std::{collections::HashMap, fs, process::Command};

    #[test]
    fn image_pipeline_reserves_header_space_for_pdb_section() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-reserve-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("input.s");
        let object = dir.join("input.obj");
        fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n movl $42, %eax\n ret\n.data\n.byte 1\n.section .rdata,\"dr\"\n.byte 2\n.section .debug$S,\"dr\"\n.long 4\n").unwrap();
        let output = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let raw = fs::read(object).unwrap();
        let objects = [Object::parse(&raw).unwrap()];
        let imports = imports::Table::new(Vec::new()).unwrap();
        let aliases = HashMap::new();
        let pdb = std::cell::RefCell::new(None);
        let image = pe_image::link(
            &objects,
            b"mainCRTStartup",
            &imports,
            ImageConfig {
                gc_sections: false,
                forced: &[],
                dll: None,
                aliases: &aliases,
                merges: &[],
                debug: true,
                resources: &[],
                manifest: None,
                pdb: Some(crate::pe::config::PdbOutput {
                    path: b"sample.pdb",
                    sources: &[],
                    result: &pdb,
                }),
            },
        )
        .unwrap();
        let pe = u32_at(&image, 0x3c).unwrap() as usize;
        assert_eq!(u16_at(&image, pe + 4 + 2).unwrap(), 4);
        assert_eq!(u32_at(&image, pe + 4 + 20 + 60).unwrap(), 1024);
        assert!(pdb.borrow().as_ref().is_some_and(|pdb| !pdb.is_empty()));
        let executable = dir.join("test.exe");
        fs::write(&executable, image).unwrap();
        let output = Command::new("wine")
            .arg(executable)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42), "{output:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn executable_and_pdb_agree_and_run() {
        let dir = std::env::temp_dir().join(format!("mitts-pdb-attach-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let object = dir.join("sample.obj");
        fs::write(&source, "int mainCRTStartup(void) { return 42; }\n").unwrap();
        let output = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let raw = fs::read(object).unwrap();
        let objects = [Object::parse(&raw).unwrap()];
        let imports = imports::Table::new(Vec::new()).unwrap();
        let aliases = HashMap::new();
        let mut image = pe_image::link(
            &objects,
            b"mainCRTStartup",
            &imports,
            ImageConfig {
                gc_sections: false,
                forced: &[],
                dll: None,
                aliases: &aliases,
                merges: &[],
                debug: false,
                resources: &[],
                manifest: None,
                pdb: None,
            },
        )
        .unwrap();
        let pe = u32_at(&image, 0x3c).unwrap() as usize;
        let header_size = u32_at(&image, pe + 4 + 20 + 60).unwrap();
        let live = comdat::select(&objects).unwrap();
        let groups = segments::groups(&objects, &live, &[]).unwrap();
        let layout = segments::place(&objects, &groups, header_size).unwrap();
        let definitions = entry::definitions(&objects, &live).unwrap();
        let imported = HashMap::new();
        let input = pdb_image::Input {
            objects: &objects,
            placements: &layout.placements,
            definitions: &definitions,
            imports: &imported,
            segments: &layout.segments,
            live: &live,
            section_headers: &[],
            sources: &[],
        };
        let before = image.clone();
        assert!(attach(&mut image, &input, b"bad\0path").is_err());
        assert_eq!(image, before);
        let pdb = attach(&mut image, &input, b"sample.pdb").unwrap();
        assert!(attach(&mut image, &input, b"other.pdb").is_err());
        let debug_rva = u32_at(&image, pe + 4 + 20 + 160).unwrap();
        let optional = pe + 4 + 20;
        let section_count = usize::from(u16_at(&image, pe + 4 + 2).unwrap());
        let sections = optional + usize::from(u16_at(&image, pe + 4 + 16).unwrap());
        let header = sections + (section_count - 1) * 40;
        assert_eq!(u32_at(&image, header + 12).unwrap(), debug_rva);
        let directory = u32_at(&image, header + 20).unwrap() as usize;
        let codeview = u32_at(&image, directory + 24).unwrap() as usize;
        let guid = image[codeview + 4..codeview + 20].to_vec();
        let executable = dir.join("sample.exe");
        let pdb_path = dir.join("sample.pdb");
        fs::write(&executable, image).unwrap();
        fs::write(&pdb_path, pdb).unwrap();
        let info = dir.join("info.bin");
        let exported = Command::new("llvm-pdbutil")
            .args(["export", "--stream=1"])
            .arg(format!("--out={}", info.display()))
            .arg(&pdb_path)
            .output()
            .unwrap();
        assert!(exported.status.success(), "{exported:?}");
        assert_eq!(&fs::read(info).unwrap()[12..28], guid);
        let output = Command::new("wine")
            .arg(&executable)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42), "{output:?}");
        let output = Command::new("llvm-readobj")
            .arg("--coff-debug-directory")
            .arg(&executable)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("sample.pdb"));
        let output = Command::new("llvm-pdbutil")
            .args(["dump", "-l", "--section-contribs"])
            .arg(&pdb_path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let dump = String::from_utf8_lossy(&output.stdout);
        assert!(
            dump.contains("sample.c") && dump.contains("SC[.text]"),
            "{dump}"
        );
        let function = objects[0]
            .symbols
            .iter()
            .flatten()
            .find(|s| s.name == b"mainCRTStartup")
            .unwrap();
        let place = layout.placements[0][(function.section - 1) as usize].unwrap();
        let segment = &layout.segments[usize::from(place.section) - 1];
        let address = format!(
            "{:04X}:{:08X}-",
            place.section,
            place.rva - segment.place.rva + function.value
        );
        assert!(dump.contains(&address), "missing line at {address}: {dump}");
        fs::remove_dir_all(dir).unwrap();
    }
}

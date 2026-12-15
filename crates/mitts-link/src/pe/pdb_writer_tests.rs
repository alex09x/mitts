/*
 * Mitts Link — PDB stream assembly tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::coff::Object;
use crate::pe::{codeview_relocate, comdat, entry, segments};
use std::{fs, process::Command};

#[test]
fn llvm_reads_assembled_pdb_streams_from_two_clang_objects() {
    let dir = std::env::temp_dir().join(format!("mitts-pdb-writer-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut raws = Vec::new();
    for name in ["first", "second"] {
        let source = dir.join(format!("{name}.c"));
        let object = dir.join(format!("{name}.obj"));
        fs::write(
            &source,
            format!("struct Item {{ int n; }}; int {name}(struct Item *p) {{ return p->n; }}\n"),
        )
        .unwrap();
        let output = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        raws.push(fs::read(object).unwrap());
    }
    let objects = raws
        .iter()
        .map(|bytes| Object::parse(bytes).unwrap())
        .collect::<Vec<_>>();
    let live = comdat::select(&objects).unwrap();
    let groups = segments::groups(&objects, &live, &[]).unwrap();
    let placed = segments::place(&objects, &groups, 512).unwrap();
    let definitions = entry::definitions(&objects, &live).unwrap();
    let relocated = codeview_relocate::collect(
        &objects,
        &placed.placements,
        &definitions,
        &HashMap::new(),
        &placed.segments,
        &live,
    )
    .unwrap();
    let inputs = objects
        .iter()
        .enumerate()
        .map(|(i, object)| Input {
            name: if i == 0 { "first" } else { "second" },
            object: if i == 0 { "first.obj" } else { "second.obj" },
            symbols: relocated
                .iter()
                .filter(|(oid, _, _)| *oid == i)
                .map(|(_, _, bytes)| bytes.as_slice())
                .collect(),
            types: object
                .sections
                .iter()
                .find(|s| s.name == b".debug$T")
                .map(|s| s.data),
        })
        .collect::<Vec<_>>();
    let sections = placed
        .segments
        .iter()
        .map(|segment| pdb_dbi_layout::Section {
            size: segment.place.size,
            characteristics: segment.flags,
        })
        .collect::<Vec<_>>();
    let mut headers = Vec::new();
    for segment in &placed.segments {
        let mut header = [0u8; 40];
        let len = segment.name.len().min(8);
        header[..len].copy_from_slice(&segment.name[..len]);
        header[8..12].copy_from_slice(&segment.place.size.to_le_bytes());
        header[12..16].copy_from_slice(&segment.place.rva.to_le_bytes());
        header[36..40].copy_from_slice(&segment.flags.to_le_bytes());
        headers.extend(header);
    }
    let mut contributions = Vec::new();
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            if let Some(place) = placed.placements[oid][sid] {
                let segment = &placed.segments[usize::from(place.section) - 1];
                contributions.push(pdb_dbi_layout::Contribution {
                    section: place.section,
                    offset: place.rva - segment.place.rva,
                    size: place.size,
                    characteristics: section.characteristics,
                    module: oid as u16,
                });
            }
        }
    }
    let layout = ImageLayout {
        sections: &sections,
        contributions: &contributions,
        section_headers: &headers,
        publics: &[],
        injected: &[],
    };
    let pdb = build_with_layout(&inputs, [0x42; 16], &layout).unwrap();
    let path = dir.join("result.pdb");
    fs::write(&path, pdb).unwrap();
    let result = Command::new("llvm-pdbutil")
        .args([
            "dump",
            "--modules",
            "--files",
            "--types",
            "--ids",
            "--symbols",
            "--section-contribs",
            "--section-map",
            "--section-headers",
            "-l",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let dump = String::from_utf8_lossy(&result.stdout);
    for (oid, object) in objects.iter().enumerate() {
        let name = if oid == 0 {
            b"first".as_slice()
        } else {
            b"second".as_slice()
        };
        let function = object
            .symbols
            .iter()
            .flatten()
            .find(|symbol| symbol.name == name)
            .unwrap();
        let place = placed.placements[oid][(function.section - 1) as usize].unwrap();
        let segment = &placed.segments[usize::from(place.section) - 1];
        let offset = place.rva - segment.place.rva + function.value;
        let address = format!("{:04X}:{:08X}-", place.section, offset);
        assert!(
            dump.contains(&address),
            "missing relocated line address {address}: {dump}"
        );
    }
    for name in [
        "first.obj",
        "second.obj",
        "first.c",
        "second.c",
        "first",
        "second",
        "Item",
        "LF_UDT_SRC_LINE",
        "SC[.text]",
    ] {
        assert!(dump.contains(name), "missing {name}: {dump}");
    }
    let mut procedure_count = 0;
    let mut lines = dump.lines();
    while let Some(line) = lines.next() {
        if line.contains("S_GPROC32") {
            let details = lines.next().unwrap();
            let end = details
                .split("end = ")
                .nth(1)
                .unwrap()
                .split(',')
                .next()
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap();
            assert!(end > 0, "missing PDB procedure scope end: {details}");
            procedure_count += 1;
        }
    }
    assert_eq!(procedure_count, 2);
    assert!(build_with_layout(
        &inputs,
        [0; 16],
        &ImageLayout {
            section_headers: &[],
            ..layout
        }
    )
    .is_err());
    fs::remove_dir_all(dir).unwrap();
}

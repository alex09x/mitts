/*
 * Mitts Link — Ordered relocation replay tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::gc::SectionGraph;
use crate::imports::Exports;
use crate::input::{InputPlan, Inputs};
use crate::object::Object;
use crate::startup::Startup;
use std::fs;
use std::process::Command;

#[test]
fn batches_keep_each_relocation_when_crossing_empty_objects_and_boundaries() {
    let ranges = batch_ranges([BATCH_SIZE, 0, 1].into_iter(), BATCH_SIZE + 1).unwrap();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].first, (0, 0));
    assert_eq!(ranges[0].last, (0, BATCH_SIZE - 1));
    assert_eq!(ranges[0].count, BATCH_SIZE);
    assert_eq!(ranges[1].first, (2, 0));
    assert_eq!(ranges[1].last, (2, 0));
    assert_eq!(ranges[1].count, 1);
}

#[test]
fn overlapping_writes_in_distinct_batches_match_ordered_serial_writes() {
    let directory = std::env::temp_dir().join(format!("mitts-link-replay-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let asm = directory.join("overlap.s");
    let input = directory.join("overlap.o");
    fs::write(
        &asm,
        ".data\npatch: .long 0\n.reloc patch, R_X86_64_32, 17\n.reloc patch, R_X86_64_32, 42\n\
         .section .data.extra,\"aw\",@progbits\nextra: .quad 0, 0\n\
         .reloc extra, R_X86_64_64, 23\n.reloc extra+8, R_X86_64_16, 29\n",
    )
    .unwrap();
    let compiler = Command::new("cc")
        .arg("-c")
        .arg(&asm)
        .arg("-o")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        compiler.status.success(),
        "{}",
        String::from_utf8_lossy(&compiler.stderr)
    );
    let bytes = fs::read(&input).unwrap();
    fs::remove_dir_all(directory).unwrap();

    let objects = [Object::parse(&bytes).unwrap()];
    let plan = InputPlan::default();
    let selection = Inputs::select(&plan, None, false, false, false).unwrap();
    let exports = Exports::default();
    let symbols = LinkSymbols::new(&objects, &[], &selection.requirements, None, &exports);
    let got = Got::default();
    let imports = Imports::new(false);
    let names = ["overlap.o".to_string()];
    let mut graph = SectionGraph::new(&objects, None);
    graph.root(0, objects[0].relocations.get(0).unwrap().section);
    let live = graph.reachable(&symbols);
    let relocations = Relocations {
        symbols: &symbols,
        got: &got,
        imports: &imports,
        names: &names,
        live: Some(&live),
        unwind: None,
        workload: 2,
    };
    let image = || {
        let mut startup = Startup::plan(&objects, &selection.requirements, false).unwrap();
        Image::place(&objects, None, Default::default(), 0, 0, None, &mut startup).unwrap()
    };
    let mut serial = image();
    relocations.apply(&mut serial, None).unwrap();
    assert_eq!(live.relocation_count(), 2);
    assert_eq!(
        SectionGraph::new(&objects, None)
            .reachable(&symbols)
            .relocation_count(),
        0
    );

    let mut batched = image();
    let batches = [0, 1].map(|index| {
        let position = (0, index);
        let job = BatchRange {
            first: position,
            last: position,
            count: 1,
        };
        let batch = relocations.prepare_batch(&batched, false, &job).unwrap();
        assert_eq!(batch.writes.len(), 1);
        batch
    });
    let patched = batches[0].writes[0].offset;
    assert_eq!(batches[1].writes[0].offset, patched);
    relocations
        .apply_batches(&mut batched, None, batches)
        .unwrap();
    assert_eq!(&batched.bytes[patched..patched + 4], &42u32.to_le_bytes());
    assert_eq!(batched.bytes, serial.bytes);

    // A job can begin inside a dead table and then encounter a failure in
    // a live table. Replay must identify the failing record in the full object.
    let mut graph = SectionGraph::new(&objects, None);
    graph.root(0, objects[0].relocations.get(2).unwrap().section);
    let other_live = graph.reachable(&symbols);
    let other = Relocations {
        live: Some(&other_live),
        ..relocations
    };
    let job = BatchRange {
        first: (0, 1),
        last: (0, 3),
        count: 3,
    };
    let batch = other.prepare_batch(&image(), false, &job).unwrap();
    assert_eq!(batch.writes.len(), 1);
    assert_eq!(batch.failed, Some((0, 3)));
    let failure = other.apply(&mut image(), None).unwrap_err();
    assert!(failure.contains("unsupported"), "{failure}");
    assert_eq!(
        other
            .apply_batches(&mut image(), None, [batch])
            .unwrap_err(),
        failure
    );
}

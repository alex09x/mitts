/*
 * Mitts Link — Parallel input preparation tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::archive::Directory;
use std::process::Command;

#[test]
fn ordered_claim_rejects_an_input_replaced_at_the_same_path() {
    let directory = std::env::temp_dir().join(format!(
        "mitts-link-prepared-identity-{}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let input = directory.join("input.o");
    let replacement = directory.join("new.o");
    fs::write(&input, b"before").unwrap();
    let prepared = || PreparedObject {
        object: PreparedElf::Relocatable(Object {
            header: Default::default(),
            sections: Vec::new(),
            symbols: Vec::new(),
            relocations: Default::default(),
            groups: Vec::new(),
        }),
        snapshot: Some(FileSnapshot::from_metadata(&fs::metadata(&input).unwrap())),
    };
    let file = InputFile::new(input.clone(), Default::default());
    assert!(matches!(
        prepared().open(&file, false).unwrap(),
        Input::Prepared(_)
    ));
    let ready = prepared();
    fs::write(&replacement, b"second").unwrap();
    fs::rename(replacement, &input).unwrap();
    let accepted = ready.open(&file, false).unwrap();
    fs::remove_dir_all(directory).unwrap();
    assert!(matches!(accepted, Input::Object(b"second")));
}

#[test]
fn ordered_archive_claim_requires_the_planned_range_and_descriptor() {
    if std::thread::available_parallelism().map_or(true, |count| count.get() < 2) {
        return;
    }
    let directory =
        std::env::temp_dir().join(format!("mitts-link-archive-hints-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let files = ["libfirst.a", "libsecond.a"]
        .map(|name| InputFile::new(directory.join(name), Default::default()));
    let assembly = directory.join("entry.s");
    let object = directory.join("entry.o");
    fs::write(
        &assembly,
        ".globl entry\nentry: ret\n.section .debug_info\n.zero 327680\n",
    )
    .unwrap();
    assert!(Command::new("cc")
        .arg("-c")
        .arg(&assembly)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap()
        .success());
    let second_object = directory.join("other.o");
    fs::copy(&object, &second_object).unwrap();
    assert!(Command::new("ar")
        .arg("rcs")
        .arg(&files[0].path)
        .arg(&object)
        .arg(&second_object)
        .status()
        .unwrap()
        .success());
    fs::copy(&files[0].path, &files[1].path).unwrap();
    let Input::Archive(mut source) = files[0].open(false).unwrap() else {
        panic!("expected archive");
    };
    let directory_index = Directory::read(&mut source).unwrap();
    let archive = directory_index.index(&Default::default()).unwrap();
    let ranges: Vec<_> = archive
        .members
        .iter()
        .map(|member| member.payload.clone())
        .collect();
    let bytes = ranges.iter().map(|range| range.len()).sum::<usize>();
    {
        let single = InputFile::new(files[0].path.clone(), Default::default());
        let len = fs::metadata(&single.path).unwrap().len() as usize;
        single.hint_archive_members(len, ranges.iter().cloned());
        let mut archive_budget = bytes;
        let ready = prepare_objects(std::slice::from_ref(&single), false, &mut archive_budget)
            .remove(&0)
            .unwrap()
            .open(&single, false)
            .unwrap();
        let Input::Archive(ArchiveSource::File(file)) = ready else {
            panic!("expected file-backed archive");
        };
        assert_eq!(archive_budget, 0);
        assert!(ranges.iter().all(|range| file.has_read_ahead(range)));
    }
    for file in &files {
        let len = fs::metadata(&file.path).unwrap().len() as usize;
        file.hint_archive_members(len, ranges.iter().cloned());
    }
    let mut archive_budget = 2 * bytes;
    let mut prepared = prepare_objects(&files, false, &mut archive_budget);
    assert_eq!(archive_budget, 0);
    assert_eq!(prepared.len(), 2);
    let prepared_first = prepared.remove(&0).unwrap().open(&files[0], false).unwrap();
    let Input::Archive(ArchiveSource::File(first)) = prepared_first else {
        panic!("expected file-backed archive");
    };
    let range = ranges[0].clone();
    assert!(first.has_read_ahead(&range));
    assert!(first.has_read_ahead(&ranges[1]));
    assert!(!first.has_read_ahead(&(range.start + 1..range.end)));
    let mut selected = ArchiveSource::File(first);
    let object = files[0]
        .member(
            &mut selected,
            archive.members.len(),
            0,
            range.clone(),
            false,
            None,
        )
        .unwrap();
    assert!(object.symbols.iter().any(|symbol| symbol.name == b"entry"));
    assert!(matches!(selected, ArchiveSource::File(file)
        if !file.has_read_ahead(&range) && file.has_read_ahead(&ranges[1])));

    let replacement = directory.join("replacement");
    fs::copy(&files[0].path, &replacement).unwrap();
    fs::rename(replacement, &files[1].path).unwrap();
    let prepared_second = prepared.remove(&1).unwrap().open(&files[1], false).unwrap();
    let Input::Archive(ArchiveSource::File(second)) = prepared_second else {
        panic!("expected file-backed archive");
    };
    assert!(!second.has_read_ahead(&range));
    let mut archive_budget = 2 * bytes;
    assert!(prepare_objects(&files, false, &mut archive_budget).is_empty());
    fs::remove_dir_all(directory).unwrap();
}

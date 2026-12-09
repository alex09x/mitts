/*
 * Mitts Link — Linux tests for archive file reads and snapshots
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::Write;

use super::{FileMember, Input, InputFile, MAGIC};
use crate::archive::Directory;

#[test]
fn scans_small_member_headers_without_reading_their_payloads() {
    const MEMBERS: usize = 256;
    let path = std::env::temp_dir().join(format!("mitts-link-archive-io-{}.a", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.write_all(MAGIC).unwrap();
    write_member(&mut file, "/", &[0; 4]);
    for _ in 0..MEMBERS {
        write_member(&mut file, "unused.o/", &[0; 2048]);
    }
    drop(file);

    let before = bytes_read();
    let input = InputFile::new(path.clone(), Default::default());
    let opened = input.open(false);
    fs::remove_file(path).unwrap();
    let Input::Archive(mut source) = opened.unwrap() else {
        panic!("expected an archive");
    };
    let directory = Directory::read(&mut source).unwrap();
    let archive = directory.index(&Default::default()).unwrap();
    assert_eq!(archive.members.len(), MEMBERS);
    assert!(archive.index.is_empty());
    if let (Some(before), Some(after)) = (before, bytes_read()) {
        let read = after - before;
        assert!(
            read < 24 * 1024,
            "read {read} bytes while scanning archive headers"
        );
    } else {
        eprintln!("Archive directory verified. Byte-count check skipped because procfs I/O counters are unavailable.");
    }
}

#[test]
fn reopening_rejects_a_replacement_with_the_same_size_and_mtime() {
    let path = std::env::temp_dir().join(format!(
        "mitts-link-archive-reopen-{}.a",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.write_all(MAGIC).unwrap();
    write_member(&mut file, "member.o/", &[0; 128 * 1024]);
    let mtime = file.metadata().unwrap().modified().unwrap();
    drop(file);

    let input = InputFile::new(path.clone(), Default::default());
    let Input::Archive(mut source) = input.open(false).unwrap() else {
        panic!("expected an archive");
    };
    source.release().unwrap();
    let replacement = path.with_extension("replacement");
    fs::copy(&path, &replacement).unwrap();
    File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_times(FileTimes::new().set_modified(mtime))
        .unwrap();
    fs::rename(replacement, &path).unwrap();
    let result = source.read::<20>(MAGIC.len() + 60);
    fs::remove_file(path).unwrap();
    assert_eq!(result.unwrap_err(), "archive changed while linking");
}

#[test]
fn complete_member_reads_reuse_the_supplied_header() {
    let mut object = vec![17; 128 * 1024];
    object[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    object[16..18].copy_from_slice(&3u16.to_le_bytes());
    let start = 4096;
    let header: [u8; 64] = object[..64].try_into().unwrap();
    let mut calls = 0;
    let member = FileMember::read(
        start..start + object.len(),
        false,
        Some(header),
        |offset, data| {
            calls += 1;
            assert_eq!(offset, start + header.len());
            assert_eq!(data.len(), object.len() - header.len());
            data.copy_from_slice(&object[header.len()..]);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert!(matches!(member, FileMember::Complete(bytes) if bytes == object));
}

fn write_member(file: &mut File, name: &str, data: &[u8]) {
    writeln!(
        file,
        "{name:16}{:<12}{:<6}{:<6}{:8}{:<10}`",
        0,
        0,
        0,
        "100644",
        data.len()
    )
    .unwrap();
    file.write_all(data).unwrap();
}

fn bytes_read() -> Option<usize> {
    let io = fs::read_to_string("/proc/thread-self/io").ok()?;
    io.lines()
        .find_map(|line| line.strip_prefix("rchar: "))?
        .parse()
        .ok()
}

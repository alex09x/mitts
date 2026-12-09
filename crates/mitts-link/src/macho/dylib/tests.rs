/*
 * Mitts Link — Mach-O dylib parsing tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::export_trie::{encode, Export};
use super::{export_names, find_reexports, reexport_name, DYLIB_USE_MARKER, LC_LOAD_DYLIB};
use std::path::Path;

#[test]
fn rejects_an_arm64_dylib_for_ios() {
    let words: [u32; 14] = [
        0xfeed_facf,
        0x0100_000c,
        0,
        6,
        1,
        24,
        0,
        0,
        0x32,
        24,
        2,
        0,
        0,
        0,
    ];
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    assert!(matches!(super::parse(&bytes), Err(error) if error.contains("does not target macOS")));
}

#[test]
fn reads_a_reexport_from_an_extended_load_command() {
    let name = b"@loader_path/libchild.dylib\0";
    let size = (28 + name.len()).next_multiple_of(8);
    let mut command = [
        LC_LOAD_DYLIB,
        size as u32,
        28,
        DYLIB_USE_MARKER,
        1 << 16,
        1 << 16,
        2,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect::<Vec<_>>();
    command.extend_from_slice(name);
    command.resize(size, 0);
    assert_eq!(
        reexport_name(LC_LOAD_DYLIB, &command).unwrap().as_deref(),
        Some("@loader_path/libchild.dylib")
    );
    command[24] = 0;
    assert_eq!(reexport_name(LC_LOAD_DYLIB, &command).unwrap(), None);
    command[8] = 24;
    assert!(reexport_name(LC_LOAD_DYLIB, &command).is_err());
}

#[test]
fn system_reexports_cannot_escape_a_selected_sdk() {
    let mut pending = Vec::new();
    let parent = Path::new("libparent.dylib");
    let root = Path::new("/dev/null");
    let names = vec!["/usr/lib/libSystem.B.dylib".to_owned()];
    let error = find_reexports(&mut pending, parent, names, Some(root)).unwrap_err();
    assert!(error.contains("libSystem.B.dylib is missing from SDK"));
    assert!(pending.is_empty());
    let local = "/tmp/liblocal.dylib";
    find_reexports(&mut pending, parent, vec![local.to_owned()], Some(root)).unwrap();
    assert_eq!(
        pending,
        [(Path::new(local).to_path_buf(), local.to_owned())]
    );
}

#[test]
fn reads_names_written_by_the_trie_encoder() {
    let exports = [
        Export {
            name: b"_a",
            offset: 1,
            flags: 0,
        },
        Export {
            name: b"_ab",
            offset: 2,
            flags: 0,
        },
        Export {
            name: b"_b",
            offset: 300,
            flags: 4,
        },
    ];
    let trie = encode(&exports).unwrap();
    let symbols = export_names(&trie, 1).unwrap();
    assert_eq!(symbols.get(b"_b".as_slice()), Some(&true));
    let mut names: Vec<_> = symbols.into_keys().collect();
    names.sort();
    assert_eq!(names, [b"_a".to_vec(), b"_ab".to_vec(), b"_b".to_vec()]);
}

#[test]
fn reads_reexport_and_resolver_terminals() {
    // root: no terminal, two edges
    let mut trie = vec![0, 2];
    trie.extend_from_slice(b"_r\0");
    trie.push(0); // patched below
    trie.extend_from_slice(b"_s\0");
    trie.push(0);
    let r = trie.len();
    // reexport: flags 8, ordinal 1, name "_x"
    trie.extend_from_slice(&[5, 8, 1, b'_', b'x', 0, 0]);
    let s = trie.len();
    // stub and resolver: flags 0x10, stub 4, resolver 8
    trie.extend_from_slice(&[3, 0x10, 4, 8, 0]);
    trie[5] = r as u8;
    trie[9] = s as u8;
    assert!(export_names(&trie, 0).unwrap_err().contains("ordinal"));
    let names = export_names(&trie, 1).unwrap();
    assert!(names.contains_key(&b"_r"[..]) && names.contains_key(&b"_s"[..]));
}

#[test]
fn rejects_malformed_tries() {
    assert!(export_names(&[0, 1, b'_', 0, 0], 0).is_err(), "cycle");
    assert!(
        export_names(&[0, 1, b'_', 0, 99], 0).is_err(),
        "child out of range"
    );
    assert!(
        export_names(&[9, 0, 0], 0).is_err(),
        "terminal out of range"
    );
    assert!(export_names(&[2, 0x40, 0, 0], 0).is_err(), "unknown flags");
    assert!(export_names(&[3, 0, 0, 0, 0], 0).is_err(), "size mismatch");
    assert!(export_names(&[0, 1, b'_'], 0).is_err(), "unterminated edge");
}

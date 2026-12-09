/*
 * Mitts Link — Persisted archive preparation tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{assert_reference, incremental, state_file, Temp};
use std::fs;
use std::path::PathBuf;

const FRAME_PREFIX: usize = 48;
const INPUT_SUMMARY: usize = 176;
const HINT_OFFSET: usize = 104;

#[test]
fn archive_hints_preserve_bytes_and_proofs_when_layout_changes() {
    let dir = Temp::new();
    let hinted = dir.0.join("hinted");
    let fresh = dir.0.join("fresh");
    let first = archive_object(&dir, "first", 5, 262_144);
    let second = archive_object(&dir, "second", 17, 393_216);
    let third = archive_object(&dir, "third", 20, 327_680);
    let libs = [
        dir.archive("libboth.a", "rcs", &[first, second]),
        dir.archive("libthird.a", "rcs", &[third]),
    ];
    let build_input = |padding| {
        let entry = dir.assemble(
            "entry",
            &format!(
                ".globl _start\n_start: call first\nmov %eax,%ebx\ncall second\n\
                 add %eax,%ebx\ncall third\nadd %eax,%ebx\n.rept {padding}\nnop\n.endr\n\
                 mov %ebx,%edi\nmov $60,%eax\nsyscall\n"
            ),
        );
        [entry, libs[0].clone(), libs[1].clone()]
    };
    assert!(!incremental(&dir, &build_input(0), &hinted));
    let hinted_file = state_file(&hinted);
    let early = fs::read(&hinted_file).unwrap();
    let first_hint = FRAME_PREFIX + 8 + INPUT_SUMMARY + HINT_OFFSET;
    let second_hint = first_hint + INPUT_SUMMARY;
    for hint in [first_hint, second_hint] {
        let length = field(&early, hint);
        let start = field(&early, hint + 8);
        let end = field(&early, hint + 16);
        assert!(start < end && end <= length && end - start >= 262_144);
    }
    let additional_start = field(&early, first_hint + 24);
    let additional_end = field(&early, first_hint + 32);
    assert!(additional_start < additional_end && additional_end <= field(&early, first_hint));

    let inputs = build_input(137);
    assert!(!incremental(&dir, &inputs, &hinted));
    let hinted_elf = fs::read(dir.0.join("a.out")).unwrap();
    let hinted_state = fs::read(&hinted_file).unwrap();
    assert!(!incremental(&dir, &inputs, &fresh));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), hinted_elf);
    assert_eq!(fs::read(state_file(&fresh)).unwrap(), hinted_state);
    assert_reference(&dir, &inputs, 42);
    assert!(incremental(&dir, &inputs, &hinted));

    let mut corrupt = hinted_state.clone();
    corrupt[first_hint + 16..first_hint + 24].copy_from_slice(&u64::MAX.to_le_bytes());
    fs::write(&hinted_file, corrupt).unwrap();
    assert!(!incremental(&dir, &inputs, &hinted));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), hinted_elf);
    assert_eq!(fs::read(&hinted_file).unwrap(), hinted_state);
    assert!(incremental(&dir, &inputs, &hinted));
}

fn field(state: &[u8], start: usize) -> u64 {
    u64::from_le_bytes(state[start..start + 8].try_into().unwrap())
}

fn archive_object(dir: &Temp, name: &str, value: u8, padding: usize) -> PathBuf {
    dir.assemble(
        name,
        &format!(
            ".globl {name}\n{name}: mov ${value},%eax\nret\n\
             .section .debug_info\n.zero {padding}\n"
        ),
    )
}

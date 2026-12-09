/*
 * Mitts Link — Differential tests for moving a section inside a layout window
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::PathBuf};

use super::{assert_reference, incremental, state_file, state_format, Temp};

#[test]
fn a_new_layout_inside_an_alignment_window_moves_the_section_and_rebases_its_reference() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (length, value, hit) in [
        (8, 42, false),
        (35, 42, true),
        (56, 42, true),
        (3, 42, true),
        (35, 47, false), // The moved section contains new bytes, not just a new address.
        (64, 47, false), // The outer alignment boundary moves.
        (72, 47, true),
    ] {
        let input = window(&dir, length, value, false);
        assert_eq!(
            incremental(&dir, std::slice::from_ref(&input), &state),
            hit,
            "length {length}"
        );
        assert_reference(&dir, &[input], value);
    }
}

#[test]
fn an_unsupported_absolute_reference_forces_full_reflow() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!incremental(&dir, &[window(&dir, 8, 42, true)], &state));
    let grown = window(&dir, 35, 42, true);
    assert!(!incremental(&dir, std::slice::from_ref(&grown), &state));
    assert_reference(&dir, &[grown], 42);
}

#[test]
fn a_verified_frame_can_rebase_only_a_proven_relocation_word() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!incremental(&dir, &[window(&dir, 8, 42, false)], &state));
    let path = state_file(&state);
    let bytes = fs::read(&path).unwrap();
    let proof_end = 48 + number(&bytes, 8);
    let mut proof = bytes[48..proof_end].to_vec();
    let summary_end = 8 + number(&proof, 0) * 176;
    let suffixes = number(&proof, summary_end + 32);
    let at = summary_end + 40 + suffixes * 8;
    assert_eq!(proof[at], 1);
    assert_eq!(number(&proof, at + 57), 1);
    let moved = number(&proof, at + 17);
    let input = window(&dir, 35, 42, false);
    for offset in [moved, 24] {
        proof[at + 65..at + 73].copy_from_slice(&(offset as u64).to_le_bytes());
        let invalid = state_format::frame(16, &proof, &bytes[proof_end + 32..]);
        fs::write(&path, invalid).unwrap();
        assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
        assert_reference(&dir, std::slice::from_ref(&input), 42);
    }
}

#[test]
fn an_unavailable_shape_keeps_the_ordinary_raw_layout() {
    use std::fmt::Write as _;

    let dir = Temp::new();
    let state = dir.0.join("layout");
    let mut assembly = String::new();
    let suffix = "x".repeat(4200);
    for index in 0..1024 {
        writeln!(assembly, ".section .long.{index}.{suffix}").unwrap();
    }
    let long_names = dir.assemble("names", &assembly);
    let initial = [window(&dir, 8, 42, false), long_names.clone()];
    assert!(!incremental(&dir, &initial, &state));
    assert!(incremental(&dir, &initial, &state));
    assert_reference(&dir, &initial, 42);
    let grown = [window(&dir, 35, 42, false), long_names];
    assert!(!incremental(&dir, &grown, &state));
    assert_reference(&dir, &grown, 42);
}

fn number(bytes: &[u8], at: usize) -> usize {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize
}

fn window(dir: &Temp, length: usize, value: i32, indirect: bool) -> PathBuf {
    let access = if indirect {
        "mov pointer(%rip),%rcx\n.section .data.pointer,\"aw\",@progbits\npointer: .quad moved\n.text"
    } else {
        "lea moved(%rip),%rcx"
    };
    dir.assemble(
        "window",
        &format!(
            r#"
        .text
        .globl _start
    _start:
        lea elastic(%rip),%rdi
        lea anchor(%rip),%rdi
        {access}
        movzbl (%rcx),%edi
        mov $60,%eax
        syscall

        .section .rodata.elastic,"a",@progbits
        .type elastic,@object
    elastic:
        .fill {length},1,0xaf
        .size elastic,.-elastic

        .section .rodata.moved,"a",@progbits
        .balign 8
    moved:
        .byte {value}

        .section .rodata.anchor,"a",@progbits
        .balign 64
    anchor:
        .byte 13
    "#
        ),
    )
}

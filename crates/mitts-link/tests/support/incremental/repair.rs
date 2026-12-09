/*
 * Mitts Link — Differential tests for edited relocation sites
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::PathBuf};

use super::{assert_reference, incremental, state_file, state_format, Temp};

const REPEATED: &str = "nop\nlea value(%rip),%rax\nlea value(%rip),%rax";
const ANCHOR: &str = ".section .text.anchor,\"axR\",@progbits\n.balign 256\nret";

#[test]
fn moved_and_repeated_pc_relative_sites_match_the_full_link() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let original = program(&dir, "lea value(%rip),%rax", 96, "");
    assert!(!incremental(&dir, &[original], &state));

    let edited = program(&dir, REPEATED, 96, "");
    assert!(incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
    let addend = program(&dir, "lea value+1(%rip),%rax", 96, "");
    assert!(incremental(&dir, std::slice::from_ref(&addend), &state));
    assert_reference(&dir, &[addend], 43);
}

#[test]
fn growing_padded_code_can_add_repeated_references() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let original = program(&dir, "lea value(%rip),%rax", 48, ANCHOR);
    assert!(!incremental(&dir, &[original], &state));

    let edited = program(&dir, REPEATED, 96, ANCHOR);
    assert!(incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
}

#[test]
fn a_reference_to_a_different_section_requires_a_full_link() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let original = program(&dir, "lea value(%rip),%rax", 96, "");
    assert!(!incremental(&dir, &[original], &state));

    let edited = program(
        &dir,
        "nop\nlea value(%rip),%rax\nlea other(%rip),%rax",
        96,
        "",
    );
    assert!(!incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 47);
}

#[test]
fn a_saved_repair_cannot_write_to_the_elf_header() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let original = program(&dir, "lea value(%rip),%rax", 96, "");
    assert!(!incremental(&dir, &[original], &state));
    let path = state_file(&state);
    let saved = fs::read(&path).unwrap();
    let end = 48 + number(&saved, 8);
    let mut proof = saved[48..end].to_vec();
    let at = first_repair(&proof) + 8; // Output offset.
    proof[at..at + 8].copy_from_slice(&24u64.to_le_bytes());
    fs::write(
        &path,
        state_format::frame(saved[6], &proof, &saved[end + 32..]),
    )
    .unwrap();

    let edited = program(&dir, REPEATED, 96, "");
    assert!(!incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
}

#[test]
fn a_packed_target_is_checked_before_it_is_applied() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let original = program(&dir, "lea value(%rip),%rax", 96, "");
    assert!(!incremental(&dir, std::slice::from_ref(&original), &state));
    let path = state_file(&state);
    let saved = fs::read(&path).unwrap();
    let end = 48 + number(&saved, 8);
    let mut proof = saved[48..end].to_vec();
    let at = first_repair(&proof) + 72 + 16; // Offset of the first target word.
    proof[at..at + 8].copy_from_slice(&96u64.to_le_bytes());
    fs::write(
        &path,
        state_format::frame(saved[6], &proof, &saved[end + 32..]),
    )
    .unwrap();

    assert!(incremental(&dir, std::slice::from_ref(&original), &state));
    assert_reference(&dir, &[original], 42);
    let edited = program(&dir, REPEATED, 96, "");
    assert!(!incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
}

fn first_repair(proof: &[u8]) -> usize {
    let at = 8 + 176 + 32; // One input summary and the invocation digest.
    let at = at + 8 + number(proof, at) * 8;
    assert_eq!(proof[at], 0); // No moving-section window.
    let at = at + 1 + 8 + 32 + 1;
    let at = at + 8 + number(proof, at) * 16;
    let patches = number(proof, at);
    let at = at + 8 + patches * 32;
    assert_eq!(proof[at], 2); // A shape with repair plans.
    let at = at + 1 + 32;
    let at = at + 8 + number(proof, at) * 8;
    assert_eq!(proof[at], 0); // No private-name witness.
    let at = at + 1 + patches * 16;
    assert_eq!(number(proof, at), 1);
    at + 8
}

fn number(bytes: &[u8], at: usize) -> usize {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize
}

fn program(dir: &Temp, lookups: &str, len: usize, anchor: &str) -> PathBuf {
    dir.assemble(
        "repair",
        &format!(
            r#"
        .text
        .globl _start
        .type _start,@function
    _start:
        {lookups}
        movzbl (%rax),%edi
        mov $60,%eax
        syscall
        .org _start+{len},0x90
        .size _start,.-_start
        {anchor}

        .section .rodata.value,"a",@progbits
        .globl value
    value:
        .byte 42,43

        .section .rodata.other,"a",@progbits
        .globl other
    other:
        .byte 47
    "#
        ),
    )
}

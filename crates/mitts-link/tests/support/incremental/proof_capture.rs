/*
 * Mitts Link — Differential checks for proofs recorded from parsed objects
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fmt::Write as _;
use std::fs;

use super::{assert_reference, incremental, llvm_entry, Temp};

#[test]
fn a_discarded_comdat_keeps_the_original_shape_proof() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let winner = dir.assemble(
        "winner",
        ".section .text.group,\"axG\",@progbits,group,comdat\n.globl group\ngroup: ret\n",
    );
    let provider = |suffix| {
        dir.assemble(
            "provider",
            &format!(
                ".section .text.group,\"axG\",@progbits,group,comdat\n.globl group\ngroup: ud2\n\
                 .text\n.globl answer.llvm.{suffix}\n.hidden answer.llvm.{suffix}\n\
                 answer.llvm.{suffix}: mov $20,%eax\nret\n"
            ),
        )
    };
    let inputs = [llvm_entry(&dir, 314159, 11), winner, provider(314159)];
    assert!(!incremental(&dir, &inputs, &state));

    llvm_entry(&dir, 271828, 22);
    provider(271828);
    assert!(incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 42);
}

#[test]
fn semantic_proof_sorts_patches_when_file_order_differs_from_section_order() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = |value| {
        dir.assemble(
            "reordered",
            &format!(
                r#"
            .text
            .globl _start
        _start:
            lea second(%rip),%rdx
            lea first(%rip),%rcx
            movzbl (%rcx),%edi
            mov $60,%eax
            syscall
            .section .rodata.first,"a",@progbits
        first: .byte {value}
            .section .rodata.second,"a",@progbits
        second: .byte 17
            "#,
            ),
        )
    };
    let original = input(31);
    let mut bytes = fs::read(&original).unwrap();
    let offset =
        |bytes: &[u8], at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    let headers = offset(&bytes, 40);
    let count = u16::from_le_bytes(bytes[60..62].try_into().unwrap()) as usize;
    let strings = u16::from_le_bytes(bytes[62..64].try_into().unwrap()) as usize;
    let names = offset(&bytes, headers + strings * 64 + 24);
    let find = |name: &[u8]| {
        (0..count)
            .find_map(|section| {
                let header = headers + section * 64;
                let index =
                    u32::from_le_bytes(bytes[header..header + 4].try_into().unwrap()) as usize;
                bytes[names + index..]
                    .starts_with(name)
                    .then_some(header + 24)
            })
            .unwrap()
    };
    let first = find(b".rodata.first\0");
    let second = find(b".rodata.second\0");
    let a = offset(&bytes, first);
    let b = offset(&bytes, second);
    assert!(a < b);
    bytes.swap(a, b);
    bytes[first..first + 8].copy_from_slice(&(b as u64).to_le_bytes());
    bytes[second..second + 8].copy_from_slice(&(a as u64).to_le_bytes());
    fs::write(&original, bytes).unwrap();
    assert!(!incremental(&dir, &[original], &state));

    let edited = input(42);
    assert!(incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
}

#[test]
fn semantic_replay_preserves_unchanged_patch_bytes_and_copies_edits() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = |value, flags| {
        let mut source = String::from(".text\n.globl _start\n_start:\n");
        for index in 0..132 {
            writeln!(source, "lea payload{index}(%rip),%rax").unwrap();
        }
        source.push_str("movzbl payload0(%rip),%edi\nmov $60,%eax\nsyscall\n");
        for index in 0..132 {
            let byte = if index == 0 { value } else { 17 };
            writeln!(
                source,
                ".section .rodata.patch{index},\"a\",@progbits\npayload{index}: .byte {byte}"
            )
            .unwrap();
        }
        let object = dir.assemble("patch_digest", &source);
        let mut bytes = fs::read(&object).unwrap();
        bytes[48] = flags; // An ELF header change forces the semantic path.
        fs::write(&object, bytes).unwrap();
        object
    };
    assert!(!incremental(&dir, &[input(31, 0)], &state));
    let unchanged = input(31, 1);
    assert!(incremental(&dir, std::slice::from_ref(&unchanged), &state));
    assert_reference(&dir, &[unchanged], 31);
    let edited = input(42, 2);
    assert!(incremental(&dir, std::slice::from_ref(&edited), &state));
    assert_reference(&dir, &[edited], 42);
}

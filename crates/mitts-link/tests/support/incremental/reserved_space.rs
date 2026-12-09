/*
 * Mitts Link — Test stable placement for growing code and read-only data
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{ok, Temp};

#[test]
fn reserved_space_keeps_a_new_code_and_data_layout_identical_to_a_full_link() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let flags = ["--reserve-section-space"];
    assert!(!incremental(
        &dir,
        &program(&dir, 48, 47, false),
        &state,
        &flags
    ));
    let grown = program(&dir, 96, 67, true);
    assert!(incremental(&dir, &grown, &state, &flags));
    assert_reference(&dir, &grown, &flags);

    let outside = program(&dir, 144, 67, true);
    assert!(!incremental(&dir, &outside, &state, &flags));
    assert_reference(&dir, &outside, &flags);
    assert!(!incremental(&dir, &outside, &state, &[]));
    assert_reference(&dir, &outside, &[]);
}

#[test]
fn changed_exception_data_and_an_unreachable_frame_keep_the_layout() {
    let dir = Temp::new();
    let path = dir.0.join("layout");
    let flags = ["--reserve-section-space"];
    let input = |value, instructions, cfa, call: &str| {
        dir.assemble(
            "exception_data",
            &format!(
                r#"
                .text
                .globl _start
                .type _start,@function
            _start:
                .cfi_startproc
                {call}
                lea payload(%rip),%rcx
                movzbl (%rcx),%edi
                mov $60,%eax
                syscall
                .cfi_endproc
                .size _start,.-_start

                .section .text.discarded,"ax",@progbits
                .type discarded,@function
            discarded:
                .cfi_startproc
                nop
                .cfi_def_cfa_offset {cfa}
                .fill {instructions},1,0x90
                ret
                .cfi_endproc
                .size discarded,.-discarded

                .section .gcc_except_table.payload,"a",@progbits
            payload:
                .byte {value}
                "#,
            ),
        )
    };
    assert!(!incremental(&dir, &input(31, 13, 8, ""), &path, &flags));
    let grown = input(42, 41, 16, "");
    assert!(incremental(&dir, &grown, &path, &flags));
    assert_reference(&dir, &grown, &flags);
    let newly_reachable = input(42, 41, 16, "call discarded");
    assert!(!incremental(&dir, &newly_reachable, &path, &flags));
    assert_reference(&dir, &newly_reachable, &flags);
}

#[test]
fn an_edited_read_only_jump_table_keeps_existing_pc_relative_targets() {
    let dir = Temp::new();
    let path = dir.0.join("layout");
    let flags = ["--reserve-section-space"];
    let input = |label, tail| {
        dir.assemble(
            "jump_table",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                lea table(%rip),%rdx
                movslq (%rdx),%rax
                add %rdx,%rax
                jmp *%rax
            .Lfirst:
                mov $31,%edi
                jmp .Lexit
            .Lsecond:
                mov $42,%edi
            .Lexit:
                mov $60,%eax
                syscall

                .section .rodata.jumps,"a",@progbits
            table:
                .long .L{label}-.
                {tail}
                "#,
            ),
        )
    };
    assert!(!incremental(
        &dir,
        &input("first", ".byte 17"),
        &path,
        &flags
    ));
    let edited = input("second", "");
    assert!(incremental(&dir, &edited, &path, &flags));
    assert_reference(&dir, &edited, &flags);
}

#[test]
fn removed_unwind_inputs_still_bound_shrinking_discarded_sections() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let flags = ["--reserve-section-space"];
    let input = |len| {
        dir.assemble(
            "partial_dead_frame",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                mov $42,%edi
                mov $60,%eax
                syscall
                .section .text.discarded,"ax",@progbits
                .type discarded,@function
            discarded:
                .fill {len},1,0x90
                .size discarded,.-discarded
                .section .eh_frame,"a",@progbits
                .balign 8
            .Lcie:
                .long .Lcie_end-.Lcie_body
            .Lcie_body:
                .long 0
                .byte 1
                .asciz "zR"
                .uleb128 1
                .sleb128 -8
                .byte 16,1,0x1b
                .byte 0x0c,7,8,0x90,1
                .balign 8,0
            .Lcie_end:
                .long .Lfde_end-.Lfde_body
            .Lfde_body:
                .long .Lfde_body-.Lcie
                .long discarded-.
                .long 24
                .byte 0
            .Lfde_end:
                .long 0
                "#,
            ),
        )
    };
    assert!(!incremental(&dir, &input(64), &state, &flags));
    let within_range = input(40);
    assert!(incremental(&dir, &within_range, &state, &flags));
    assert_reference(&dir, &within_range, &flags);
    let invalid = input(16);
    let output = dir
        .link(&[invalid])
        .args([
            "--gc-sections",
            "--reserve-section-space",
            "--incremental-state",
        ])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("each FDE to describe a range"));
}

fn program(dir: &Temp, text_len: usize, data_len: usize, repeat: bool) -> PathBuf {
    let extra = if repeat {
        "nop\nlea value(%rip),%rcx"
    } else {
        ""
    };
    dir.assemble(
        "reserved",
        &format!(
            r#"
            .text
            .globl _start
            .type _start,@function
        _start:
            lea value(%rip),%rcx
            {extra}
            movzbl (%rcx),%edi
            mov $60,%eax
            syscall
            .org _start+{text_len}-4,0x90
            .long value-.
            .size _start,.-_start

            .section .rodata.value,"a",@progbits
            .type value,@object
        value:
            .byte 42
            .org value+{data_len},0x17
            .size value,.-value
            "#,
        ),
    )
}

fn incremental(dir: &Temp, input: &Path, state: &Path, flags: &[&str]) -> bool {
    let output = ok(dir
        .link(&[input.to_path_buf()])
        .env("MITTS_LINK_TRACE", "1")
        .args(["--gc-sections", "--incremental-state"])
        .arg(state)
        .args(flags));
    String::from_utf8_lossy(&output.stdout).contains("reused incremental layout")
}

fn assert_reference(dir: &Temp, input: &Path, flags: &[&str]) {
    let full = dir.0.join("full");
    ok(dir
        .link(&[input.to_path_buf()])
        .args(flags)
        .args(["--gc-sections", "-o"])
        .arg(&full));
    let output = dir.0.join("a.out");
    assert_eq!(fs::read(&output).unwrap(), fs::read(full).unwrap());
    assert_eq!(Command::new(output).status().unwrap().code(), Some(42));
}

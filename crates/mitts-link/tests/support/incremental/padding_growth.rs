/*
 * Mitts Link — Reusing an aligned layout after data size edits
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{assert_reference, incremental, ok, Temp};
use std::path::PathBuf;
use std::process::Command;

#[test]
fn read_only_data_can_resize_within_the_same_alignment_band() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (length, reused) in [
        (24, false),
        (48, true),
        (12, true),
        (80, false),
        (68, true),
        (64, false),
        (64, true),
    ] {
        let inputs = [message(&dir, length, false)];
        assert_eq!(
            incremental(&dir, &inputs, &state),
            reused,
            "length {length}"
        );
        assert_reference(&dir, &inputs, 42);
        let output = Command::new(dir.0.join("a.out")).output().unwrap();
        assert_eq!(output.stdout, vec![b'x'; length]);
    }
}

#[test]
fn a_read_only_tail_keeps_the_relocated_pointer_and_clears_released_bytes() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (tail, reused) in [(6, false), (120, true), (4, true)] {
        let input = dir.assemble(
            "pointer",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                lea anchor(%rip),%rcx
                call *pointer(%rip)
                mov %eax,%edi
                mov $60,%eax
                syscall
            helper:
                mov $42,%eax
                ret

                .section .rodata.pointer,"a",@progbits
            pointer:
                .quad helper
                .fill {tail},1,0x7f

                .section .rodata.anchor,"a",@progbits
                .balign 128
            anchor:
                .byte 13
                "#
            ),
        );
        assert_eq!(
            incremental(&dir, std::slice::from_ref(&input), &state),
            reused,
            "tail {tail}"
        );
        assert_reference(&dir, &[input], 42);
    }
}

#[test]
fn a_resize_cannot_leave_a_referenced_symbol_outside_its_section() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!incremental(&dir, &[message(&dir, 32, true)], &state));
    let previous = std::fs::read(dir.0.join("a.out")).unwrap();
    let output = dir
        .link(&[message(&dir, 12, true)])
        .arg("--gc-sections")
        .arg("--incremental-state")
        .arg(&state)
        .env("MITTS_LINK_TRACE", "1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("outside its input section"), "{error}");
    assert_eq!(std::fs::read(dir.0.join("a.out")).unwrap(), previous);
}

#[test]
fn an_exported_section_is_relinked_to_update_its_output_header() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let output = dir.0.join("a.out");
    let input = |length| {
        dir.assemble(
            "export",
            &format!(
                ".section .rodata.exposed,\"a\",@progbits\n.globl exposed\n.type exposed,@object\n\
             exposed: .fill {length},1,120\n.size exposed,8\n\
             .section .rodata.anchor,\"a\",@progbits\n.balign 64\n.byte 1\n"
            ),
        )
    };
    for length in [16, 32] {
        let input = [input(length)];
        let result = ok(dir
            .link(&input)
            .args(["-shared", "--incremental-state"])
            .arg(&state)
            .env("MITTS_LINK_TRACE", "1"));
        assert!(!String::from_utf8_lossy(&result.stdout).contains("reused incremental layout"));
        let full = dir.0.join("full.so");
        ok(dir.link(&input).args(["-shared", "-o"]).arg(&full));
        assert_eq!(
            std::fs::read(&output).unwrap(),
            std::fs::read(full).unwrap()
        );
    }
    let previous = std::fs::read(&output).unwrap();
    let failure = dir
        .link(&[input(4)])
        .args(["-shared", "--incremental-state"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr)
        .contains("dynamic export exposed extends beyond its section"));
    assert_eq!(std::fs::read(output).unwrap(), previous);
}

fn message(dir: &Temp, length: usize, end_reference: bool) -> PathBuf {
    let reference = if end_reference {
        "lea later(%rip),%rcx\n.globl later\n.set later,message+24"
    } else {
        ""
    };
    dir.assemble(
        "message",
        &format!(
            r#"
            .text
            .globl _start
        _start:
            lea anchor(%rip),%rcx
            lea trailer(%rip),%rcx
            {reference}
            lea message(%rip),%rsi
            mov ${length},%edx
            mov $1,%eax
            mov $1,%edi
            syscall
            mov $42,%edi
            mov $60,%eax
            syscall

            .section .rodata.message,"a",@progbits
        message:
            .fill {length},1,120

            .section .rodata.anchor,"a",@progbits
            .balign 64
        anchor:
            .byte 1

            .section .rodata.trailer,"a",@progbits
            .balign 64
        trailer:
            .byte {length}
            "#
        ),
    )
}

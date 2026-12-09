/*
 * Mitts Link — Parallel ELF relocation tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::fs;
use std::process::Command;

#[test]
fn relocation_batches_preserve_overlapping_write_order() {
    let dir = Temp::new();
    let input = dir.assemble(
        "large",
        r#"
        .text
        .globl _start
    _start:
        lea table+199996(%rip),%rcx
        movslq (%rcx),%rax
        add %rcx,%rax
        call *%rax
        add patch(%rip),%eax
        mov %eax,%edi
        mov $60,%eax
        syscall
    leaf:
        mov $42,%eax
        ret
        .section .rodata.table,"a",@progbits
    table:
        .rept 50000
        .long leaf - .
        .endr
    patch:
        .long 0
        .reloc patch, R_X86_64_32, 17
        .reloc patch, R_X86_64_32, 42
        "#,
    );
    let inputs = [input];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(["--gc-sections", "-o"])
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).arg("--gc-sections"));
    let output = dir.0.join("a.out");
    assert_eq!(Command::new(reference).status().unwrap().code(), Some(84));
    assert_eq!(Command::new(&output).status().unwrap().code(), Some(84));
    let first = fs::read(&output).unwrap();
    ok(dir.link(&inputs).arg("--gc-sections"));
    assert_eq!(fs::read(&output).unwrap(), first);
}

#[test]
fn relocation_batches_report_the_first_error_in_input_order() {
    let dir = Temp::new();
    let input = dir.assemble(
        "errors",
        r#"
        .text
        .globl _start
    _start:
        lea table(%rip),%rax
        lea tail(%rip),%rax
        ret
        .section .rodata.table,"a",@progbits
    table:
        .rept 2500
        .long _start - .
        .endr
        .long missing_early - .
        .rept 2000
        .long _start - .
        .endr
        "#,
    );
    let tail = dir.assemble(
        "tail",
        r#"
        .section .rodata.tail,"a",@progbits
        .globl tail
    tail:
        .rept 46000
        .long _start - .
        .endr
        .long missing_late - .
        "#,
    );
    let output = dir
        .link(&[input, tail])
        .arg("--gc-sections")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("undefined symbol missing_early"), "{error}");
    assert!(!dir.0.join("a.out").exists());
}

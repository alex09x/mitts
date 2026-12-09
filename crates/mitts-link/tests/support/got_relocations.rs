/*
 * Mitts Link — x86-64 GOT relocation tests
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
fn emits_got_slots_for_functions_data_and_undefined_weak_symbols() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .text
        .globl _start
        .weak absent_hook, absent_other
        _start:
            mov 0(%rip), %rax
            .reloc .-4, R_X86_64_REX_GOTPCRELX, answer - 4
            lea answer@GOTPCREL(%rip), %rcx
            cmp (%rcx), %rax
            jne fail
            mov (%rax), %edi
            lea absent_hook@GOTPCREL(%rip), %rax
            lea absent_other@GOTPCREL(%rip), %rcx
            cmp %rcx, %rax
            je fail
            cmpq $0, (%rax)
            jne fail
            cmpq $0, (%rcx)
            jne fail
            call *0(%rip)
            .reloc .-4, R_X86_64_GOTPCRELX, increment - 4
            jmp exit
        fail:
            mov $1, %edi
        exit:
            mov $60, %eax
            syscall
        "#,
    );
    let library = dir.assemble(
        "library",
        r#"
        .section .text.increment,"ax",@progbits
        .globl increment
        increment:
            add $1, %edi
            ret
        .section .rodata.answer,"a",@progbits
        .globl answer
        answer:
            .long 42
        "#,
    );
    let inputs = [start, dir.archive("libpic.a", "rcs", &[library])];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(["--no-relax", "--gc-sections", "-o"])
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).arg("--gc-sections"));
    let executable = dir.0.join("a.out");
    let native = Command::new(&executable).output().unwrap();
    let expected = Command::new(&reference).output().unwrap();
    assert_eq!(expected.status.code(), Some(43));
    assert_eq!(native.status, expected.status);
    assert_eq!(native.stdout, expected.stdout);
    assert_eq!(native.stderr, expected.stderr);
    let before = fs::read(&executable).unwrap();
    ok(dir.link(&inputs).arg("--gc-sections"));
    assert_eq!(fs::read(executable).unwrap(), before);
}

#[test]
fn plans_no_slot_for_an_unresolved_symbol_in_dead_code() {
    let dir = Temp::new();
    let input = dir.assemble(
        "input",
        r#"
        .globl _start
        _start:
            xor %edi, %edi
            mov $60, %eax
            syscall
        .section .text.dead,"ax",@progbits
            call *missing@GOTPCREL(%rip)
        "#,
    );
    let inputs = [input];
    let fail = dir.link(&inputs).output().unwrap();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("undefined symbol missing"));
    ok(dir.link(&inputs).arg("--gc-sections"));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn identifies_the_object_requesting_an_invalid_got_target() {
    let dir = Temp::new();
    let input = dir.assemble(
        "request",
        r#"
        .globl _start
        _start: mov debug_symbol@GOTPCREL(%rip), %rax
        .section .debug_probe,"",@progbits
        .globl debug_symbol
        debug_symbol: .long 0
        "#,
    );
    let result = dir.link(&[input]).output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("request.o: symbol debug_symbol is outside the load image"),
        "{stderr}"
    );
}

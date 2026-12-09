/*
 * Mitts Link — Incremental replay of relocated string labels
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::Path, process::Command};

use super::{ok, Temp};

#[test]
fn moved_string_labels_update_direct_and_loader_relocations() {
    check(&[], false, "");
    if let Some(loader) = ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-musl-x86_64.so.1"]
        .into_iter()
        .find(|loader| Path::new(loader).is_file())
    {
        check(&["-pie", "--dynamic-linker", loader], false, "");
    }
}

#[test]
fn a_got_reference_to_a_moved_string_requires_a_full_link() {
    check(&[], true, "");
}

#[test]
fn a_discarded_candidate_does_not_invalidate_other_string_labels() {
    check(
        &[],
        false,
        r#"
        .section .data.overlapping,"aw",@progbits
    overlap:
        .quad fixed
        .reloc overlap,R_X86_64_64,fixed
        .section .text.unsupported,"ax",@progbits
        mov fixed@GOTPCREL(%rip), %rax
        .section .rodata.str1.1.fixed,"aMS",@progbits,1
        .globl fixed
        .hidden fixed
        .type fixed,@object
    fixed:
        .byte 10, 0
        .size fixed, .-fixed
        "#,
    );
}

fn check(flags: &[&str], through_got: bool, extra: &str) {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let address = if through_got {
        "mov target@GOTPCREL(%rip), %rdx"
    } else {
        "lea target(%rip), %rdx"
    };
    for (iteration, prefix, value) in [(0, "padding", 31), (1, "more padding", 42)] {
        let object = dir.assemble(
            "labels",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                {address}
                mov stored_pointer(%rip), %rcx
                cmp %rcx, %rdx
                jne .Lbad
                movzbl (%rcx), %edi
                jmp .Lexit
            .Lbad:
                mov $73, %edi
            .Lexit:
                mov $60, %eax
                syscall

                .section .rodata.str1.1,"aMS",@progbits,1
                .type prefix,@object
            prefix:
                .asciz "{prefix}"
                .size prefix, .-prefix
                .globl target
                .hidden target
                .type target,@object
            target:
                .byte {value}, 0
                .size target, .-target

                .section .data.rel.ro,"aw",@progbits
                .balign 8
            stored_pointer:
                .quad target
                {extra}
                "#
            ),
        );
        let inputs = [object];
        let output = ok(dir
            .link(&inputs)
            .env("MITTS_LINK_TRACE", "1")
            .args(flags)
            .args(["--reserve-section-space", "--incremental-state"])
            .arg(&state));
        let reused = output
            .stdout
            .starts_with(b"mitts-link: reused incremental layout");
        assert_eq!(reused, iteration == 1 && !through_got);

        let full = dir.0.join("full");
        ok(dir
            .link(&inputs)
            .args(flags)
            .args(["--reserve-section-space", "-o"])
            .arg(&full));
        let executable = dir.0.join("a.out");
        assert_eq!(fs::read(&executable).unwrap(), fs::read(full).unwrap());
        assert_eq!(
            Command::new(executable).status().unwrap().code(),
            Some(value)
        );
    }
}

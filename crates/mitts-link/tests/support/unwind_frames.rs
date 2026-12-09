/*
 * Mitts Link — ELF unwind integration tests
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
fn emits_searchable_frames_from_multiple_objects() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .text
        .globl _start
        _start:
            call helper
        .Lafter_call:
            mov %eax, %edi
            mov $60, %eax
            syscall
        .Lcode_end:

        .section .eh_frame,"a",@progbits
        .balign 8
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16, 1, 0x1b
        .byte 0x0c, 7, 8, 0x90, 1
        .balign 8, 0
        .Lcie_end:
        .long .Lfde_end - .Lfde_body
        .Lfde_body:
        .long .Lfde_body - .Lcie
        .long _start - .
        .long .Lcode_end - _start
        .byte 0
        .byte 1
        .long .Lafter_call - .
        .Lfde_end:
        .long .Lempty_end - .Lempty_body
        .Lempty_body:
        .long .Lempty_body - .Lcie
        .long _start - .
        .long 0
        .byte 0
        .Lempty_end:
        .long 0
        "#,
    );
    let helper = dir.assemble(
        "helper",
        r#"
        .text
        .globl helper
        helper:
        .cfi_startproc
            push %rbp
            .cfi_adjust_cfa_offset 8
            .cfi_offset %rbp, -16
            mov $42, %eax
            pop %rbp
            .cfi_adjust_cfa_offset -8
            ret
        .cfi_endproc
        "#,
    );
    let inputs = [start, helper];
    let elf = dir.0.join("a.out");
    let reference = dir.0.join("reference");
    ok(&mut dir.link(&inputs));
    ok(Command::new("ld").arg("-o").arg(&reference).args(&inputs));
    let expected = Command::new(reference).output().unwrap();
    let actual = Command::new(&elf).output().unwrap();
    assert_eq!(expected.status.code(), Some(42));
    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);

    let bytes = fs::read(&elf).unwrap();
    let phdr = word(&bytes, 32) as usize;
    let count = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let segment = bytes[phdr..phdr + count * 56]
        .as_chunks::<56>()
        .0
        .iter()
        .find(|entry| unsigned(*entry, 0) == 0x6474_e550)
        .unwrap();
    let offset = word(segment, 8) as usize;
    let address = word(segment, 16) as i64;
    let header = &bytes[offset..offset + word(segment, 32) as usize];
    assert_eq!(&header[..4], &[1, 0x1b, 0x03, 0x3b]);
    assert_eq!(unsigned(header, 8), 2);
    let frame = usize::try_from(offset as i64 + 4 + signed(header, 4)).unwrap();
    assert_eq!(unsigned(&bytes, frame + 4), 0); // The first record is a CIE.
    let mut previous_pc = 0;
    for entry in header[12..].as_chunks::<8>().0 {
        let pc = address + signed(entry, 0);
        let fde = usize::try_from(offset as i64 + signed(entry, 4)).unwrap();
        let field = fde + 8;
        let from_frame = address - offset as i64 + field as i64 + signed(&bytes, field);
        let cie = fde + 4 - unsigned(&bytes, fde + 4) as usize;
        assert!(cie >= frame && cie < fde);
        assert_eq!(unsigned(&bytes, cie + 4), 0);
        assert_eq!(pc, from_frame);
        assert!(pc > previous_pc);
        if previous_pc == 0 {
            assert_eq!(pc, word(&bytes, 24) as i64);
        } else {
            assert_eq!(bytes[(pc - address + offset as i64) as usize], 0x55); // push %rbp
        }
        previous_pc = pc;
    }
    let frames = ok(Command::new("readelf").args(["-wf"]).arg(&elf));
    let frames = String::from_utf8(frames.stdout).unwrap();
    assert_eq!(frames.matches(" FDE cie=").count(), 3, "{frames}");
    assert!(frames.contains("DW_CFA_set_loc"), "{frames}");
    ok(&mut dir.link(&inputs));
    assert_eq!(fs::read(&elf).unwrap(), bytes);
}

#[test]
fn keeps_tail_labels_and_section_addends_at_the_same_address() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        _start:
            mov .Lby_section(%rip), %rax
            cmp .Lby_symbol(%rip), %rax
            jne .Lbad
            cmpl $0, (%rax)
            jne .Lbad
            xor %edi, %edi
            jmp .Lexit
        .Lbad:
            mov $1, %edi
        .Lexit:
            mov $60, %eax
            syscall
        .section .rodata
        .Lby_section: .quad .Ltail
        .Lby_symbol: .quad frame_tail
        .section .eh_frame,"a",@progbits
        .balign 8
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16, 1, 0x1b
        .Lcie_end:
        .globl frame_tail
        frame_tail:
        .Ltail: .long 0
        "#,
    );
    let helper = dir.assemble("helper", ".text\n.cfi_startproc\nret\n.cfi_endproc\n");
    ok(&mut dir.link(&[start, helper]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn resolves_symbols_in_a_terminator_only_object() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        _start:
        .cfi_startproc
            leaq frame_end(%rip), %rax
            leaq after_frame_end(%rip), %rcx
            sub %rax, %rcx
            cmp $4, %rcx
            jne failure
            cmpl $0, (%rax)
            jne failure
            xor %edi, %edi
            jmp exit
        failure:
            mov $1, %edi
        exit:
            mov $60, %eax
            syscall
        .cfi_endproc
        "#,
    );
    let terminator = dir.assemble(
        "terminator",
        r#"
        .section .eh_frame,"a",@progbits
        .balign 8
        .globl frame_end, after_frame_end
        frame_end:
            .long 0
        after_frame_end:
        "#,
    );
    ok(&mut dir.link(&[start, terminator]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn rejects_relocations_over_unwind_record_metadata() {
    let dir = Temp::new();
    let object = dir.assemble(
        "bad_relocation",
        r#"
        .globl _start
        _start: ret
        .section .eh_frame,"a",@progbits
        .Lcie:
        .long .Lend - .Lbody
        .reloc .Lcie, R_X86_64_32, _start
        .Lbody:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16, 1, 0x1b
        .Lend:
        "#,
    );
    let result = dir.link(&[object]).output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains(".eh_frame relocation"), "{stderr}");
}

#[test]
fn rejects_truncated_unwind_without_replacing_output() {
    let dir = Temp::new();
    let obj = dir.assemble(
        "malformed",
        ".globl _start\n_start: ret\n.section .eh_frame,\"a\",@progbits\n.long 20\n.long 0\n",
    );
    let elf = dir.0.join("a.out");
    fs::write(&elf, b"previous").unwrap();
    let result = dir.link(&[obj]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains(".eh_frame"));
    assert_eq!(fs::read(elf).unwrap(), b"previous");
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn unsigned(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn signed(bytes: &[u8], at: usize) -> i64 {
    i64::from(unsigned(bytes, at) as i32)
}

/*
 * Mitts Link — ELF section group selection and reachability tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::fs;
use std::path::Path;
use std::process::Command;

/// GCC gives a C++ inline variable STB_GNU_UNIQUE in its own COMDAT group, as libFuzzer's
/// `std::piecewise_construct`; it links as a global defined once.
#[test]
fn links_gnu_unique_symbols_from_comdat_groups() {
    let dir = Temp::new();
    let start = dir.assemble(
        "entry",
        r#"
        .globl _start
        _start:
            mov answer(%rip),%edi
            mov $60,%eax
            syscall
        "#,
    );
    let provider = |name| {
        dir.assemble(
            name,
            r#"
            .weak answer
            .section .rodata.answer,"aG",@progbits,answer,comdat
            .type answer,@gnu_unique_object
            .size answer,4
            answer: .long 42
        "#,
        )
    };
    let first = provider("first");
    let second = provider("second");
    let symbols = ok(Command::new("readelf").arg("-sW").arg(&first));
    assert!(String::from_utf8_lossy(&symbols.stdout).contains("UNIQUE"));
    ok(&mut dir.link(&[start, first, second]));
    let run = Command::new(dir.0.join("a.out")).output().unwrap();
    assert_eq!(run.status.code(), Some(42));
}

#[test]
fn keeps_one_comdat_group_and_only_indexes_its_unwind_ranges() {
    let dir = Temp::new();
    let start = dir.assemble(
        "entry",
        r#"
        .globl _start
        _start:
            call pick
            cmp group_data(%rip),%eax
            jne mismatch
            mov %eax,%edi
            jmp exit
        mismatch:
            mov $7,%edi
        exit:
            mov $60,%eax
            syscall
        "#,
    );
    let provider = |name, value| {
        dir.assemble(
            name,
            &format!(
                r#"
            .section .text.pick,"axG",@progbits,pick,comdat
            .globl pick
            .type pick,@function
            pick:
            .cfi_startproc
                mov ${value},%eax
                ret
            .cfi_endproc
            .section .rodata.pick,"aG",@progbits,pick,comdat
            .globl group_data
            group_data: .long {value}
        "#
            ),
        )
    };
    let first = provider("first", 42);
    let second = provider("second", 17);
    let reference = dir.0.join("reference");
    let executable = dir.0.join("a.out");
    for (inputs, code) in [
        ([start.clone(), first.clone(), second.clone()], 42),
        ([start.clone(), second, first], 17),
    ] {
        for options in [&[][..], &["--gc-sections"][..]] {
            ok(Command::new("ld")
                .args(options)
                .arg("--eh-frame-hdr")
                .arg("-o")
                .arg(&reference)
                .args(&inputs));
            ok(dir.link(&inputs).args(options));
            let expected = Command::new(&reference).status().unwrap();
            assert_eq!(expected.code(), Some(code));
            assert_eq!(Command::new(&executable).status().unwrap(), expected);
            assert_eq!(live_frames(&executable), live_frames(&reference));
            assert_eq!(live_frames(&executable), 1);
        }
    }
}

#[test]
fn section_gc_treats_non_comdat_groups_as_a_unit() {
    let dir = Temp::new();
    let input = dir.assemble(
        "group",
        r#"
        .section .text.entry,"axG",@progbits,ordinary_group
        .globl _start
        _start:
            mov $60,%eax
            xor %edi,%edi
            syscall
        .section .rodata.grouped,"aG",@progbits,ordinary_group
            .ascii "data from a retained group"
        .section .rodata.unrelated,"a",@progbits
            .ascii "unrelated data"
        "#,
    );
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(["--gc-sections", "-o"])
        .arg(&reference)
        .arg(&input));
    ok(dir.link(&[input]).arg("--gc-sections"));
    for file in [reference, dir.0.join("a.out")] {
        let image = fs::read(file).unwrap();
        assert!(contains(&image, b"data from a retained group"));
        assert!(!contains(&image, b"unrelated data"));
    }
}

#[test]
fn an_unreferenced_discarded_definition_does_not_pull_an_archive_member() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        ".globl _start,clash\n_start: call group_fn\nmov $60,%eax\nxor %edi,%edi\nsyscall\nclash: ret\n",
    );
    let first = dir.assemble(
        "first",
        ".section .text.group_fn,\"axG\",@progbits,group_fn,comdat\n.globl group_fn\ngroup_fn: ret\n",
    );
    let second = dir.assemble(
        "second",
        ".section .text.group_fn,\"axG\",@progbits,group_fn,comdat\n.globl group_fn,extra\ngroup_fn: ret\nextra: ret\n",
    );
    let extra = dir.assemble("extra", ".globl extra,clash\nextra: ret\nclash: ret\n");
    let inputs = [
        entry,
        first,
        second,
        dir.archive("libextra.a", "rcs", &[extra]),
    ];
    let reference = dir.0.join("reference");
    ok(Command::new("ld").arg("-o").arg(&reference).args(&inputs));
    ok(&mut dir.link(&inputs));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn grouped_frames_keep_their_group_without_reviving_dead_code() {
    let dir = Temp::new();
    let input = dir.assemble(
        "frames",
        r#"
        .text
        .globl _start
        _start:
            call live
            mov $60,%eax
            xor %edi,%edi
            syscall
        .section .text.live,"ax",@progbits
        live: ret
        .Llive_end:
        .section .text.dead,"ax",@progbits
        dead: jmp missing@PLT
        .Ldead_end:
        .section .rodata.marker,"aG",@progbits,frames
        .ascii "the frame group kept this data"
        .section .eh_frame,"aG",@progbits,frames
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16,1,0x1b,0x0c,7,8,0x90,1
        .Lcie_end:
        .macro frame start,end
        .long .Lfde_end\@ - .Lfde_body\@
        .Lfde_body\@:
        .long .Lfde_body\@ - .Lcie
        .long \start - .
        .long \end - \start
        .byte 0
        .Lfde_end\@:
        .endm
        frame live,.Llive_end
        frame dead,.Ldead_end
        "#,
    );
    ok(dir.link(&[input]).arg("--gc-sections"));
    let executable = dir.0.join("a.out");
    ok(&mut Command::new(&executable));
    let image = fs::read(&executable).unwrap();
    assert!(contains(&image, b"the frame group kept this data"));
    assert_eq!(live_frames(&executable), 1);
}

#[test]
fn an_unwind_reference_can_keep_records_in_a_later_group() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "forward_reference",
        r#"
        .text
        .globl _start
        _start: mov $60,%eax
            xor %edi,%edi
            syscall
        .Lentry_end:
        .section .eh_frame,"a",@progbits
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zPR"
        .uleb128 1
        .sleb128 -8
        .byte 16,6,0x9b
        .long personality_slot - .
        .byte 0x1b,0x0c,7,8,0x90,1
        .Lcie_end:
        .long .Lentry_fde_end - .Lentry_fde
        .Lentry_fde:
        .long .Lentry_fde - .Lcie
        .long _start - .
        .long .Lentry_end - _start
        .byte 0
        .Lentry_fde_end:
        "#,
    );
    let provider = dir.assemble(
        "later_frames",
        r#"
        .section .text.another,"ax",@progbits
        .Lother: ret
        .Lother_end:
        .section .text.personality,"ax",@progbits
        .Lpersonality: xor %eax,%eax
            ret
        .section .eh_frame,"aG",@progbits,later_records
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16,1,0x1b,0x0c,7,8
        .byte 0x16,16,9,0x03
        .globl personality_slot
        personality_slot: .quad .Lpersonality
        .Lcie_end:
        .long .Lfde_end - .Lfde_body
        .Lfde_body:
        .long .Lfde_body - .Lcie
        .long .Lother - .
        .long .Lother_end - .Lother
        .byte 0
        .Lfde_end:
        "#,
    );
    ok(dir.link(&[entry, provider]).arg("--gc-sections"));
    let executable = dir.0.join("a.out");
    ok(&mut Command::new(&executable));
    assert_eq!(live_frames(&executable), 2);
}

#[test]
fn an_export_keeps_grouped_unwind_records_and_the_code_they_describe() {
    let dir = Temp::new();
    let object = dir.assemble(
        "exported_fde",
        r#"
        .section .text.unreferenced,"ax",@progbits
        .Lfunction: ret
        .Lend:
        .section .eh_frame,"aG",@progbits,exported_frame,comdat
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16,1,0x1b,0x0c,7,8,0x90,1
        .Lcie_end:
        .globl exported_frame
        .type exported_frame,@object
        exported_frame:
        .long .Lfde_end - .Lfde_body
        .Lfde_body:
        .long .Lfde_body - .Lcie
        .long .Lfunction - .
        .long .Lend - .Lfunction
        .byte 0
        .Lfde_end:
        .size exported_frame, .-exported_frame
        .section .note.GNU-stack,"",@progbits
        "#,
    );
    ok(dir.link(&[object]).args(["-shared", "--gc-sections"]));
    assert_eq!(live_frames(&dir.0.join("a.out")), 1);
}

fn live_frames(executable: &Path) -> usize {
    let output = ok(Command::new("readelf").args(["-W", "-wf"]).arg(executable));
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(" pc="))
        .filter_map(|(_, range)| range.trim().split_once(".."))
        .filter(|(start, end)| start != end)
        .count()
}

fn contains(image: &[u8], text: &[u8]) -> bool {
    image.windows(text.len()).any(|bytes| bytes == text)
}

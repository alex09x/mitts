/*
 * Mitts Link — ELF section GC integration tests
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

#[test]
fn removes_dead_archive_sections_without_retaining_them_through_fdes() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        r#"
        .section .text.boot,"ax",@progbits
        .globl boot
        boot:
        .cfi_startproc
            call used
            mov %eax, %edi
            mov $60, %eax
            syscall
        .cfi_endproc
        "#,
    );
    let library = dir.assemble(
        "library",
        r#"
        .section .text.used,"ax",@progbits
        .globl used
        used:
        .cfi_startproc
            mov .Lanswer(%rip), %eax
            ret
        .cfi_endproc

        .section .text.dead,"ax",@progbits
        .cfi_startproc
            leaq .Ldead_data(%rip), %rax
            call missing_from_dead_code
            ret
        .cfi_endproc
        .section .rodata.dead,"a",@progbits
        .Ldead_data:
            .ascii "discard this section"
            .zero 32768

        .section .rodata.answer,"a",@progbits
        .Lanswer: .long 42

        .section .rodata.retained,"aR",@progbits
            .quad .Lretained_dependency
        .section .rodata.retained_dependency,"a",@progbits
        .Lretained_dependency:
            .ascii "retain this dependency"
        "#,
    );
    let archive = dir.archive("libexample.a", "rcs", &[library]);
    let inputs = [entry, archive];
    let executable = dir.0.join("a.out");
    fs::write(&executable, b"old image").unwrap();
    let fail = dir
        .link(&inputs)
        .args(["--entry", "boot", "--gc-sections", "--no-gc-sections"])
        .output()
        .unwrap();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("missing_from_dead_code"));
    assert_eq!(fs::read(&executable).unwrap(), b"old image");

    ok(dir.link(&inputs).args(["--entry", "boot", "--gc-sections"]));
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(["--gc-sections", "--eh-frame-hdr", "-e", "boot", "-o"])
        .arg(&reference)
        .args(&inputs));
    let actual = Command::new(&executable).output().unwrap();
    let expected = Command::new(&reference).output().unwrap();
    assert_eq!(actual.status.code(), Some(42));
    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    assert_eq!(nonempty_frames(&executable), 2);
    assert_eq!(nonempty_frames(&reference), 2);

    let image = fs::read(&executable).unwrap();
    assert!(!contains(&image, b"discard this section"));
    assert!(contains(&image, b"retain this dependency"));
    ok(dir.link(&inputs).args(["--entry", "boot", "--gc-sections"]));
    assert_eq!(fs::read(executable).unwrap(), image);
}

#[test]
fn reports_missing_symbols_from_retained_sections() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        r#"
        .text
        .globl _start
        _start: ret
        .section .rodata.retain,"aR",@progbits
        .quad missing_from_retain
        "#,
    );
    let fail = dir.link(&[entry]).arg("--gc-sections").output().unwrap();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("missing_from_retain"));
}

#[test]
fn keeps_referenced_or_explicitly_retained_frames_with_their_code() {
    for (flags, entry, status) in [
        (
            "a",
            "leaq frame(%rip), %rcx\nleaq 8(%rcx), %rcx\nmovslq (%rcx), %rax\nadd %rcx, %rax\ncall *%rax\nmov %eax, %edi",
            42,
        ),
        ("aR", "xor %edi, %edi", 0),
    ] {
        let dir = Temp::new();
        let start = dir.assemble(
            "start",
            &format!(".text\n.globl _start\n_start:\n{entry}\nmov $60, %eax\nsyscall\n"),
        );
        let referenced = framed_function(&dir, "referenced", flags, 0);
        ok(dir.link(&[start, referenced]).arg("--gc-sections"));
        let exe = dir.0.join("a.out");
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(status));
        assert_eq!(nonempty_frames(&exe), 1);
    }
}

#[test]
fn omits_frame_contributions_that_no_live_section_uses() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".text\n.globl _start\n_start: xor %edi, %edi\nmov $60, %eax\nsyscall\n",
    );
    let dead = framed_function(&dir, "unused", "a", 32768);
    let input = [start, dead];
    let exe = dir.0.join("a.out");
    ok(&mut dir.link(&input));
    assert!(fs::metadata(&exe).unwrap().len() > 32768);
    ok(dir.link(&input).arg("--gc-sections"));
    ok(&mut Command::new(&exe));
    let data = fs::read(exe).unwrap();
    assert!(data.len() < 4096);
    assert!(!contains(&data, b".eh_frame"));
}

fn framed_function(dir: &Temp, name: &str, flags: &str, nop_bytes: usize) -> std::path::PathBuf {
    dir.assemble(
        name,
        &format!(
            r#"
        .section .text.framed,"ax",@progbits
        .Lfunction:
            mov $42, %eax
            ret
        .Lfunction_end:
        .section .eh_frame,"{flags}",@progbits
        .balign 8
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zR"
        .uleb128 1
        .sleb128 -8
        .byte 16, 1, 0x1b, 0x0c, 7, 8, 0x90, 1
        .Lcie_end:
        .globl frame
        frame:
        .long .Lfde_end - .Lfde_body
        .Lfde_body:
        .long .Lfde_body - .Lcie
        .long .Lfunction - .
        .long .Lfunction_end - .Lfunction
        .byte 0
        .zero {nop_bytes}
        .Lfde_end:
        "#
        ),
    )
}

fn nonempty_frames(executable: &Path) -> usize {
    let frames = ok(Command::new("readelf").args(["-wf"]).arg(executable));
    String::from_utf8_lossy(&frames.stdout)
        .lines()
        .filter_map(|line| line.split_once(" pc="))
        .filter_map(|(_, range)| range.trim().split_once(".."))
        .filter(|(start, end)| start != end)
        .count()
}

fn contains(data: &[u8], pattern: &[u8]) -> bool {
    data.windows(pattern.len()).any(|window| window == pattern)
}

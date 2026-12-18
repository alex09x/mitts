/*
 * Mitts Link — Linux CRT initialization and GNU property tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{interpreter, ok, readelf, Temp};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn runs_the_system_crt_with_ordered_initializers_and_finalizers() {
    let Some(libc) = compiler_file("libc.so.6") else {
        eprintln!("system CRT test requires glibc");
        return;
    };
    let dir = Temp::new();
    let source = dir.0.join("main.c");
    fs::write(
        &source,
        r#"
        #include <stdio.h>

        int order;
        static void preinit(void) { order = 3; }
        __attribute__((section(".preinit_array"), used))
        static void (*const prepare)(void) = preinit;

        __attribute__((constructor(200))) static void later(void) { order = order * 10 + 2; }
        __attribute__((constructor(101))) static void earlier(void) { order = order * 10 + 1; }
        __attribute__((constructor)) static void default_order(void) { order = order * 10 + 6; }
        __attribute__((destructor(101))) static void first(void) { puts("finish earlier"); }
        __attribute__((destructor(200))) static void second(void) { puts("finish later"); }

        int main(void) {
            if (order != 31256)
                return 42;
            return puts("C runtime initialized") < 0;
        }
        "#,
    )
    .unwrap();
    let main = dir.0.join("main.o");
    ok(Command::new("cc")
        .args([
            "-c",
            "-O2",
            "-fPIE",
            "-ffunction-sections",
            "-fdata-sections",
            "-o",
        ])
        .arg(&main)
        .arg(&source));
    let last_numbered = dir.assemble(
        "last_numbered",
        r#"
        .text
        .Lnumbered:
            imull $10, order(%rip), %eax
            add $5, %eax
            mov %eax, order(%rip)
            ret
        .section .init_array.65535,"aw",@init_array
        .quad .Lnumbered
        .section .note.GNU-stack,"",@progbits
        "#,
    );
    // LLVM emits retained initializer arrays with a zero sh_entsize.
    let mut numbered_bytes = fs::read(&last_numbered).unwrap();
    let headers = u64::from_le_bytes(numbered_bytes[40..48].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(numbered_bytes[60..62].try_into().unwrap()) as usize;
    let array = numbered_bytes[headers..headers + count * 64]
        .as_chunks_mut::<64>()
        .0
        .iter_mut()
        .find(|header| header[4..8] == 14u32.to_le_bytes())
        .expect("numbered initializer section");
    array[56..64].fill(0);
    fs::write(&last_numbered, numbered_bytes).unwrap();
    let inputs = [
        compiler_file("Scrt1.o").expect("glibc startup object"),
        compiler_file("crti.o").expect("CRT prologue"),
        compiler_file("crtbeginS.o").expect("compiler startup object"),
        main,
        last_numbered,
        libc,
        compiler_file("crtendS.o").expect("compiler finalization object"),
        compiler_file("crtn.o").expect("CRT epilogue"),
    ];
    let loader = interpreter();
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args([
            "-pie",
            "--dynamic-linker",
            &loader,
            "--gc-sections",
            "-z",
            "now",
            "-z",
            "relro",
            "-o",
        ])
        .arg(&reference)
        .args(&inputs));
    let expected = ok(&mut Command::new(reference));
    assert_eq!(
        expected.stdout,
        b"C runtime initialized\nfinish later\nfinish earlier\n"
    );
    ok(dir
        .link(&inputs)
        .args(["-pie", "--dynamic-linker", &loader, "--gc-sections"]));
    let executable = dir.0.join("a.out");
    let actual = ok(&mut Command::new(&executable));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    let elf = readelf(&["-W", "-d", "-n"], &executable);
    for marker in [
        "(INIT)",
        "(FINI)",
        "(PREINIT_ARRAY)",
        "(INIT_ARRAY)",
        "(FINI_ARRAY)",
        "NT_GNU_ABI_TAG",
    ] {
        assert!(elf.contains(marker), "{marker} missing from:\n{elf}");
    }
    let bytes = fs::read(&executable).unwrap();
    ok(dir
        .link(&inputs)
        .args(["-pie", "--dynamic-linker", &loader, "--gc-sections"]));
    assert_eq!(fs::read(executable).unwrap(), bytes);
}

#[test]
fn merges_x86_isa_requirements_and_intersects_feature_properties() {
    let dir = Temp::new();
    let marked = dir.assemble(
        "marked",
        r#"
        .text
        .globl _start
        _start: endbr64
            mov $60,%eax
            xor %edi,%edi
            syscall
        .section .note.gnu.property,"a",@note
        .balign 8
        .long 4,64,5
        .ascii "GNU\0"
        .long 0xc0000002,4,3,0
        .long 0xc0008002,4,1,0
        .long 0xc0010001,4,1,0
        .long 0xc0010002,4,1,0
        "#,
    );
    let data_only = dir.assemble("data", ".data\n.globl value\nvalue: .quad 42\n");
    for (inputs, cet) in [
        (vec![marked.clone()], true),
        (vec![marked, data_only], false),
    ] {
        let reference = dir.0.join("reference");
        ok(Command::new("ld").arg("-o").arg(&reference).args(&inputs));
        ok(&mut dir.link(&inputs));
        let actual = readelf(&["-W", "-l", "-n"], &dir.0.join("a.out"));
        let expected = readelf(&["-W", "-l", "-n"], &reference);
        for detail in ["x86 ISA needed: x86-64-baseline", "GNU_PROPERTY"] {
            assert!(actual.contains(detail), "{actual}");
            assert!(expected.contains(detail), "{expected}");
        }
        assert_eq!(expected.contains("x86 feature: IBT, SHSTK"), cet);
        assert_eq!(actual.contains("x86 feature: IBT, SHSTK"), cet);
        assert_eq!(actual.contains("x86 ISA used: x86-64-baseline"), cet);
        assert_eq!(expected.contains("x86 ISA used: x86-64-baseline"), cet);
    }
}

#[test]
fn preserves_concatenated_abi_tag_records() {
    let dir = Temp::new();
    let input = dir.assemble(
        "abi",
        r#"
        .globl _start
        _start: mov $60,%eax
            xor %edi,%edi
            syscall
        .section .note.ABI-tag,"a",@note
        .balign 4
        .long 4,16,1
        .ascii "GNU\0"
        .long 0,3,2,0
        .long 4,16,1
        .ascii "GNU\0"
        .long 0,4,4,0
        "#,
    );
    ok(dir.link(&[input]).arg("--gc-sections"));
    let exe = dir.0.join("a.out");
    ok(&mut Command::new(&exe));
    let notes = readelf(&["-W", "-n"], &exe);
    assert!(notes.contains("ABI: 3.2.0"), "{notes}");
    assert!(notes.contains("ABI: 4.4.0"), "{notes}");
}

#[test]
fn preserves_present_zero_gnu_used_properties() {
    let dir = Temp::new();
    let input = dir.assemble(
        "zero_used",
        r#"
        .globl _start
        _start: mov $60,%eax
            xor %edi,%edi
            syscall
        .section .note.gnu.property,"a",@note
        .balign 8
        .long 4,32,5
        .ascii "GNU\0"
        .long 0xc0010001,4,0,0
        .long 0xc0010002,4,0,0
        "#,
    );
    ok(Command::new("ld")
        .arg("-o")
        .arg(dir.0.join("reference"))
        .arg(&input));
    ok(&mut dir.link(&[input]));
    for executable in [dir.0.join("reference"), dir.0.join("a.out")] {
        let notes = readelf(&["-W", "-n"], &executable);
        assert!(notes.contains("x86 feature used: <None>"), "{notes}");
        assert!(notes.contains("x86 ISA used:"), "{notes}");
    }
}

#[test]
fn keeps_numbered_preinit_entries_before_bare_ones() {
    let dir = Temp::new();
    let input = dir.assemble(
        "preinit",
        r#"
        .text
        .globl _start
        _start:
            mov value(%rip), %edi
            mov $60,%eax
            syscall
        .Lfirst:
            movl $40, value(%rip)
            ret
        .Lsecond:
            addl $2, value(%rip)
            ret
        .data
        value: .long 0
        .section .preinit_array,"aw",@preinit_array
        .quad .Lsecond
        .section .preinit_array.101,"aw",@preinit_array
        .quad .Lfirst
        "#,
    );
    ok(dir
        .link(&[input])
        .args(["-pie", "--dynamic-linker", &interpreter(), "--gc-sections"]));
    let status = Command::new(dir.0.join("a.out")).status().unwrap();
    assert_eq!(status.code(), Some(42));
}

pub(super) fn compiler_file(name: &str) -> Option<PathBuf> {
    let result = ok(Command::new("cc").arg(format!("-print-file-name={name}")));
    let path = PathBuf::from(String::from_utf8(result.stdout).ok()?.trim());
    path.is_file().then_some(path)
}

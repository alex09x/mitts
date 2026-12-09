/*
 * Mitts Link — Executable exports used by shared libraries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{interpreter, ok, readelf, Temp};
use std::fs;
use std::process::Command;

#[test]
fn import_only_dso_pulls_a_strong_callback_from_a_later_archive() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        r#"
        .globl _start
        _start:
            movzbl ended(%rip), %edi
            mov $60, %eax
            syscall
        .data
        .hidden ended
        .globl ended
        ended: .byte 17
        "#,
    );
    let constructor = dir.assemble(
        "constructor",
        r#"
        .text
        .Linitialize:
            jmp callback@PLT
        .section .init_array,"aw",@init_array
        .quad .Linitialize
        "#,
    );
    let callback = dir.assemble(
        "callback",
        r#"
        .section .text.callback,"ax",@progbits
        .globl callback
        .type callback,@function
        callback:
            movb $42, ended(%rip)
            ret
        "#,
    );
    let library = dir.0.join("libinit.so.1");
    ok(Command::new("ld")
        .args([
            "-shared",
            "--hash-style=gnu",
            "-soname",
            "libinit.so.1",
            "-o",
        ])
        .arg(&library)
        .arg(constructor));
    let archive = dir.archive("libcallback.a", "rcs", &[callback]);
    let options = ["-pie", "--dynamic-linker", &interpreter(), "--gc-sections"];
    let inputs = [entry, library, archive];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(options)
        .arg("-o")
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).args(options));
    let executable = dir.0.join("a.out");
    let expected = Command::new(reference)
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    let actual = Command::new(&executable)
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    assert_eq!(expected.code(), Some(42));
    assert_eq!(actual, expected);

    let previous = fs::read(&executable).unwrap();
    let mut sectionless = fs::read(&inputs[1]).unwrap();
    sectionless[40..48].fill(0);
    sectionless[58..64].fill(0);
    fs::write(&inputs[1], sectionless).unwrap();
    let failed = dir.link(&inputs).args(options).output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr)
        .contains("empty GNU hash needs a section header or DT_HASH"));
    assert_eq!(fs::read(executable).unwrap(), previous);
}

#[test]
fn preempts_a_default_visible_definition_inside_a_shared_library() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        ".globl _start\n_start: call library_fn@PLT\nmov %eax,%edi\nmov $60,%eax\nsyscall\n",
    );
    let shared = dir.assemble(
        "shared",
        ".globl library_fn,choice\n.type choice,@function\nlibrary_fn: jmp choice@PLT\nchoice: mov $17,%eax\nret\n",
    );
    let override_obj = dir.assemble(
        "override",
        ".section .text.override,\"ax\",@progbits\n.globl choice\n.type choice,@function\nchoice: mov $42,%eax\nret\n",
    );
    let library = dir.0.join("libpreempt.so.1");
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libpreempt.so.1", "-o"])
        .arg(&library)
        .arg(shared));
    let inputs = [entry, override_obj, library];
    let options = ["-pie", "--dynamic-linker", &interpreter(), "--gc-sections"];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(options)
        .arg("-o")
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).args(options));
    let after = dir.0.join("a.out");
    let expected = Command::new(reference)
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    let actual = Command::new(&after)
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    assert_eq!(expected.code(), Some(42));
    assert_eq!(actual, expected);
    assert!(readelf(&["-W", "--dyn-syms"], &after)
        .lines()
        .any(|line| line.ends_with(" choice")));
}

#[test]
fn accepts_a_sectionless_shared_library_with_only_the_null_symbol() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        ".globl _start\n_start: xor %edi,%edi\nmov $60,%eax\nsyscall\n",
    );
    let object = dir.assemble("private", ".Lprivate: ret\n");
    let library = dir.0.join("libempty.so");
    ok(Command::new("ld")
        .args([
            "-shared",
            "--hash-style=gnu",
            "-soname",
            "libempty.so",
            "-o",
        ])
        .arg(&library)
        .arg(object));
    let mut bytes = fs::read(&library).unwrap();
    bytes[40..48].fill(0);
    bytes[58..64].fill(0);
    fs::write(&library, bytes).unwrap();
    ok(dir
        .link(&[entry, library])
        .args(["-pie", "--dynamic-linker", &interpreter()]));
    ok(Command::new(dir.0.join("a.out")).env("LD_LIBRARY_PATH", &dir.0));
}

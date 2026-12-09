/*
 * Mitts Link — ELF shared-library import execution tests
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

#[path = "shared_exports.rs"]
mod shared_exports;

#[test]
fn consumes_default_and_explicit_versions_and_imported_data() {
    let dir = Temp::new();
    let provider = dir.assemble(
        "provider",
        r#"
        .text
        .globl old_call, new_call
        .type old_call,@function
        .type new_call,@function
        old_call: mov $17, %eax
            ret
        new_call: mov $42, %eax
            ret
        .symver old_call,answer@TEST_1
        .symver new_call,answer@@TEST_2
        .data
        .globl counter
        .type counter,@object
        counter: .quad 21, 31
        .size counter, 16
        "#,
    );
    let script = dir.0.join("versions.map");
    fs::write(
        &script,
        "TEST_1 { global: answer; };\nTEST_2 { global: answer; counter; local: *; } TEST_1;\n",
    )
    .unwrap();
    let library = dir.0.join("libnumbers.so.1");
    ok(Command::new("ld")
        .args([
            "-shared",
            "--hash-style=gnu",
            "-soname",
            "libnumbers.so.1",
            "--version-script",
        ])
        .arg(script)
        .arg("-o")
        .arg(&library)
        .arg(provider));

    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        .symver old_answer,answer@TEST_1
        _start:
            call answer@PLT
            cmp $42, %eax
            jne fail
            call old_answer@PLT
            cmp $17, %eax
            jne fail
            mov counter@GOTPCREL(%rip), %rax
            cmpq $21, (%rax)
            jne fail
            mov pointer(%rip), %rcx
            cmpq $31, (%rcx)
            jne fail
            add $8, %rax
            cmp %rax, %rcx
            jne fail
            xor %edi, %edi
            jmp done
        fail:
            mov $42, %edi
        done:
            mov $60, %eax
            syscall
        .section .data.rel.ro.pointer,"aw",@progbits
        pointer: .quad counter+8
        "#,
    );
    let inputs = [start, library];
    let loader = interpreter();
    let options = ["-pie", "--dynamic-linker", &loader, "--gc-sections"];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(options)
        .arg("-o")
        .arg(&reference)
        .args(&inputs));
    let mut sectionless = fs::read(&inputs[1]).unwrap();
    sectionless[40..48].fill(0); // e_shoff
    sectionless[58..64].fill(0); // e_shentsize, e_shnum, e_shstrndx
    fs::write(&inputs[1], sectionless).unwrap();
    ok(dir.link(&inputs).args(options));
    let native = dir.0.join("a.out");
    let expected = ok(Command::new(reference).env("LD_LIBRARY_PATH", &dir.0));
    let actual = ok(Command::new(&native).env("LD_LIBRARY_PATH", &dir.0));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);

    let elf = readelf(&["-W", "-d", "-V", "-r"], &native);
    for marker in [
        "[libnumbers.so.1]",
        "TEST_1",
        "TEST_2",
        "R_X86_64_GLOB_DAT",
        "R_X86_64_64",
    ] {
        assert!(elf.contains(marker), "{marker} missing from:\n{elf}");
    }
    let bytes = fs::read(&native).unwrap();
    ok(dir.link(&inputs).args(options));
    assert_eq!(fs::read(native).unwrap(), bytes);
}

#[test]
fn shared_libraries_satisfy_archive_references_in_link_line_order() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call choice@PLT\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let shared = dir.assemble(
        "shared",
        ".globl choice\n.type choice,@function\nchoice: mov $43, %eax\nret\n",
    );
    let static_obj = dir.assemble(
        "static",
        ".globl choice\n.type choice,@function\nchoice: mov $17, %eax\nret\n",
    );
    let library = dir.0.join("libshared.so");
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libshared.so", "-o"])
        .arg(&library)
        .arg(shared));
    let archive = dir.archive("libfallback.a", "rcs", &[static_obj]);
    let loader = interpreter();
    let options = ["-pie", "--dynamic-linker", &loader, "--gc-sections"];
    for (first, second, code) in [(&library, &archive, 43), (&archive, &library, 17)] {
        let inputs = [start.clone(), first.clone(), second.clone()];
        let reference = dir.0.join("reference");
        ok(Command::new("ld")
            .args(options)
            .arg("-o")
            .arg(&reference)
            .args(&inputs));
        ok(dir.link(&inputs).args(options));
        let native = Command::new(dir.0.join("a.out"))
            .env("LD_LIBRARY_PATH", &dir.0)
            .status()
            .unwrap();
        let expected = Command::new(reference)
            .env("LD_LIBRARY_PATH", &dir.0)
            .status()
            .unwrap();
        assert_eq!(expected.code(), Some(code));
        assert_eq!(native, expected);
    }
}

#[test]
fn merged_hidden_visibility_requires_a_local_definition() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        _start:
            call choice@PLT
            cmp $42, %eax
            jne failure
            call hidden_value
            mov %eax, %edi
            jmp exit
        failure:
            mov $1, %edi
        exit:
            mov $60, %eax
            syscall
        "#,
    );
    let hidden = dir.assemble(
        "hidden",
        ".weak choice\n.hidden choice\n.globl hidden_value\nhidden_value: jmp choice@PLT\n",
    );
    let shared = dir.assemble(
        "shared",
        ".globl choice\n.type choice,@function\nchoice: mov $17, %eax\nret\n",
    );
    let local = dir.assemble(
        "local",
        ".globl choice\n.type choice,@function\nchoice: mov $42, %eax\nret\n",
    );
    let library = dir.0.join("libshared.so");
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libshared.so", "-o"])
        .arg(&library)
        .arg(shared));
    let archive = dir.archive("liblocal.a", "rcs", &[local]);
    let inputs = [start, library, hidden, archive];
    let loader = interpreter();
    let options = ["-pie", "--dynamic-linker", &loader, "--gc-sections"];
    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(options)
        .arg("-o")
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).args(options));
    let expected = Command::new(reference)
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    assert_eq!(expected.code(), Some(42));
    let actual = Command::new(dir.0.join("a.out"))
        .env("LD_LIBRARY_PATH", &dir.0)
        .status()
        .unwrap();
    assert_eq!(actual, expected);
}

#[test]
fn retains_executable_callbacks_for_weak_shared_library_references() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call library_fn@PLT\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let object = dir.assemble(
        "library",
        r#"
        .weak callback
        .globl library_fn
        .type library_fn,@function
        library_fn:
            mov callback@GOTPCREL(%rip), %rax
            test %rax,%rax
            je absent
            jmp *%rax
        absent:
            mov $17, %eax
            ret
        "#,
    );
    let callback = dir.assemble("callback",
        ".section .text.callback,\"ax\",@progbits\n.globl callback\n.type callback,@function\ncallback: mov $42, %eax\nret\n");
    let library = dir.0.join("libcallback.so");
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libcallback.so", "-o"])
        .arg(&library)
        .arg(object));
    let loader = interpreter();
    let options = ["-pie", "--dynamic-linker", &loader, "--gc-sections"];
    for (inputs, code) in [
        (vec![start.clone(), library.clone()], 17),
        (vec![start, callback, library], 42),
    ] {
        let reference = dir.0.join("reference");
        ok(Command::new("ld")
            .args(options)
            .arg("-o")
            .arg(&reference)
            .args(&inputs));
        ok(dir.link(&inputs).args(options));
        let expected = Command::new(&reference)
            .env("LD_LIBRARY_PATH", &dir.0)
            .status()
            .unwrap();
        let executable = dir.0.join("a.out");
        let actual = Command::new(&executable)
            .env("LD_LIBRARY_PATH", &dir.0)
            .status()
            .unwrap();
        assert_eq!(expected.code(), Some(code));
        assert_eq!(actual, expected);
        let symbols = readelf(&["-W", "--dyn-syms"], &executable);
        assert_eq!(
            symbols.lines().any(|line| line.ends_with(" callback")),
            code == 42
        );
    }
}

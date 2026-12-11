/*
 * Mitts Build — PIE loader integration for Linux ELF targets
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::path::Path;
use std::process::Command;

use super::{assemble, execute, ok, Target, Temp, ARM64, RISCV64};

#[test]
fn riscv64_pie_binds_a_function_and_data_through_the_loader() {
    let entry = r#"
        .globl _start
    _start:
        call answer
    .Lgot:
        auipc t0, %got_pcrel_hi(outside)
        ld t0, %pcrel_lo(.Lgot)(t0)
        lw t0, 0(t0)
        add a0, a0, t0
    .Lexternal:
        auipc t1, %pcrel_hi(external_pointer)
        ld t1, %pcrel_lo(.Lexternal)(t1)
        lw t1, 0(t1)
        add a0, a0, t1
    .Llocal:
        auipc t1, %pcrel_hi(local_pointer)
        ld t1, %pcrel_lo(.Llocal)(t1)
        lw t1, 0(t1)
        add a0, a0, t1
        li a7, 93
        ecall
        .data
        .p2align 3
    external_pointer:
        .dword outside
    local_pointer:
        .dword inside
    inside:
        .word 10
    "#;
    let library = r#"
        .globl answer
        .type answer,@function
    answer:
        li a0, 10
        ret
        .data
        .globl outside
        .type outside,@object
    outside:
        .word 11
    "#;
    link_pie(RISCV64, "/lib/ld-linux-riscv64-lp64d.so.1", entry, library);
}

#[test]
fn aarch64_pie_binds_a_function_and_data_through_the_loader() {
    let entry = r#"
        .globl _start
    _start:
        bl answer
        adrp x1, :got:outside
        ldr x1, [x1, :got_lo12:outside]
        ldr w1, [x1]
        add w0, w0, w1
        adrp x1, external_pointer
        ldr x1, [x1, :lo12:external_pointer]
        ldr w1, [x1]
        add w0, w0, w1
        adrp x1, local_pointer
        ldr x1, [x1, :lo12:local_pointer]
        ldr w1, [x1]
        add w0, w0, w1
        mov x8, #93
        svc #0
        .data
        .p2align 3
    external_pointer:
        .xword outside
    local_pointer:
        .xword inside
    inside:
        .word 10
    "#;
    let library = r#"
        .globl answer
        .type answer,%function
    answer:
        mov w0, #10
        ret
        .data
        .globl outside
        .type outside,%object
    outside:
        .word 11
    "#;
    link_pie(ARM64, "/lib/ld-linux-aarch64.so.1", entry, library);
}

fn link_pie(target: Target, loader: &str, entry: &str, library: &str) {
    let runner = std::env::var_os(target.runner);
    if !target.native && runner.is_none() {
        return;
    }
    let temp = Temp::new();
    let main = assemble(&temp.0, &target, "entry", entry);
    let member = assemble(&temp.0, &target, "library", library);
    let lib = temp.0.join("libfixture.so");
    reference_dso(target.emulation, &member, &lib);

    let executable = temp.0.join("fixture");
    ok(Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "-m",
            target.emulation,
            "-pie",
            "--dynamic-linker",
            loader,
            "-o",
        ])
        .arg(&executable)
        .arg(main)
        .arg("-L")
        .arg(&temp.0)
        .arg("-lfixture"));
    let image = fs::read(&executable).unwrap();
    assert_eq!(&image[16..18], &3u16.to_le_bytes());
    assert_eq!(&image[18..20], &target.machine.to_le_bytes());
    let result = execute(runner, &executable);
    assert_eq!(result.status.code(), Some(42), "{result:?}");
}

fn reference_dso(emulation: &str, object: &Path, output: &Path) {
    let result = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let libdir = String::from_utf8(result.stdout).unwrap();
    let lld = Path::new(libdir.trim()).join("../bin/rust-lld");
    ok(Command::new(lld)
        .args([
            "-flavor",
            "gnu",
            "-m",
            emulation,
            "-shared",
            "-soname",
            "libfixture.so",
            "-o",
        ])
        .arg(output)
        .arg(object));
}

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
    .Loutside:
        auipc t0, %got_pcrel_hi(outside)
        ld t0, %pcrel_lo(.Loutside)(t0)
        lw a0, 0(t0)
        addi a0, a0, -1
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
        adrp x1, :got:outside
        ldr x1, [x1, :got_lo12:outside]
        ldr w0, [x1]
        sub w0, w0, #1
        ret
        .data
        .globl outside
        .type outside,%object
    outside:
        .word 11
    "#;
    link_pie(ARM64, "/lib/ld-linux-aarch64.so.1", entry, library);
}

#[test]
fn gcc_links_a_riscv64_pie_with_the_system_startup() {
    gcc_pie(RISCV64, "int main(void) { return 42; }\n", &[]);
}

#[test]
fn gcc_links_an_aarch64_pie_with_the_system_startup() {
    gcc_pie(ARM64, "int main(void) { return 42; }\n", &[]);
}

const TLS_PROGRAM: &str = r#"
#include <pthread.h>
#include <stdint.h>

__thread int number = 21;

static void *worker(void *unused) {
    (void)unused;
    number += 21;
    return (void *)(intptr_t)number;
}

int main(void) {
    pthread_t thread;
    void *result = 0;
    if (pthread_create(&thread, 0, worker, 0) || pthread_join(thread, &result))
        return 1;
    return number == 21 ? (int)(intptr_t)result : 2;
}
"#;

#[test]
fn riscv64_initial_exec_tls_uses_positive_thread_offset() {
    let entry = r#"
        .text
        .globl _start
    _start:
        la tp, simulated_tls
        la.tls.ie t0, number
        add t0, t0, tp
        lw a0, 0(t0)
        li a7, 93
        ecall
        .data
        .p2align 3
    simulated_tls:
        .word 0
        .word 42
        .section .tdata,"awT",@progbits
        .word 0
        .globl number
        .type number,@tls_object
    number:
        .word 0
    "#;
    let library = ".text\n.globl answer\nanswer: ret\n.data\n.globl outside\noutside: .word 0\n";
    link_pie(RISCV64, "/lib/ld-linux-riscv64-lp64d.so.1", entry, library);
}

#[test]
fn gcc_riscv64_general_dynamic_tls_is_independent_per_thread() {
    gcc_pie(
        RISCV64,
        TLS_PROGRAM,
        &["-fPIC", "-ftls-model=global-dynamic", "-pthread"],
    );
}

#[test]
fn gcc_riscv64_local_exec_tls_is_independent_per_thread() {
    gcc_pie(
        RISCV64,
        TLS_PROGRAM,
        &["-ftls-model=local-exec", "-pthread"],
    );
}

#[test]
fn gcc_riscv64_initial_exec_tls_is_independent_per_thread() {
    gcc_pie(
        RISCV64,
        TLS_PROGRAM,
        &["-fPIC", "-ftls-model=initial-exec", "-pthread"],
    );
}

#[test]
fn gcc_aarch64_tls_descriptors_are_independent_per_thread() {
    gcc_pie(
        ARM64,
        TLS_PROGRAM,
        &["-fPIC", "-ftls-model=global-dynamic", "-pthread"],
    );
}

#[test]
fn gcc_aarch64_initial_exec_tls_is_independent_per_thread() {
    gcc_pie(
        ARM64,
        TLS_PROGRAM,
        &["-fPIC", "-ftls-model=initial-exec", "-pthread"],
    );
}

#[test]
fn gcc_aarch64_initial_exec_tls_from_shared_library() {
    gcc_initial_exec_tls_from_shared_library(ARM64);
}

#[test]
fn gcc_riscv64_initial_exec_tls_from_shared_library() {
    gcc_initial_exec_tls_from_shared_library(RISCV64);
}

fn gcc_initial_exec_tls_from_shared_library(target: Target) {
    if !target.native {
        return;
    }
    let temp = Temp::new();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_mitts-link"), temp.0.join("ld.bfd")).unwrap();
    let lib = temp.0.join("lib.c");
    let main = temp.0.join("main.c");
    fs::write(
        &lib,
        "__thread int number = 21;\nint read_number(void) { return number; }\n",
    )
    .unwrap();
    fs::write(
        &main,
        TLS_PROGRAM
            .replace(
                "__thread int number = 21;",
                "extern __thread int number;\nextern int read_number(void);",
            )
            .replace(
                "pthread_t thread;",
                "if (read_number() != 21) return 3;\n    pthread_t thread;",
            ),
    )
    .unwrap();
    let mut shared = Command::new("gcc");
    shared
        .args([
            "-shared",
            "-fPIC",
            "-ftls-model=initial-exec",
            "-fuse-ld=bfd",
            "-fno-use-linker-plugin",
            "-B",
        ])
        .arg(&temp.0)
        .arg(&lib)
        .args(["-Wl,--build-id=none,--hash-style=sysv", "-o"])
        .arg(temp.0.join("libfixture.so"));
    ok(&mut shared);
    let mut executable = Command::new("gcc");
    executable
        .args([
            "-fPIE",
            "-pie",
            "-fPIC",
            "-ftls-model=initial-exec",
            "-pthread",
            "-fuse-ld=bfd",
            "-fno-use-linker-plugin",
            "-B",
        ])
        .arg(&temp.0)
        .arg(&main)
        .arg("-L")
        .arg(&temp.0)
        .arg("-lfixture")
        .args(["-Wl,--build-id=none,--hash-style=sysv", "-o"])
        .arg(temp.0.join("fixture"));
    ok(&mut executable);
    let result = Command::new(temp.0.join("fixture"))
        .env("LD_LIBRARY_PATH", &temp.0)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
}

#[test]
fn gcc_aarch64_local_exec_tls_is_independent_per_thread() {
    gcc_pie(ARM64, TLS_PROGRAM, &["-ftls-model=local-exec", "-pthread"]);
}

fn gcc_pie(target: Target, program: &str, extra_flags: &[&str]) {
    if !target.native {
        return;
    }
    let temp = Temp::new();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_mitts-link"), temp.0.join("ld.bfd")).unwrap();
    let source = temp.0.join("fixture.c");
    fs::write(&source, program).unwrap();
    let driver = || {
        let mut gcc = Command::new("gcc");
        gcc.args([
            "-fPIE",
            "-pie",
            "-fuse-ld=bfd",
            "-fno-use-linker-plugin",
            "-B",
        ])
        .arg(&temp.0)
        .args(extra_flags)
        .arg(&source);
        gcc
    };
    let version = driver().arg("-Wl,--version").output().unwrap();
    assert!(version.status.success(), "{version:?}");
    assert!(String::from_utf8_lossy(&version.stdout).contains("mitts-link"));
    let executable = temp.0.join("fixture");
    ok(driver()
        .arg("-Wl,--build-id=none,--hash-style=sysv")
        .arg("-o")
        .arg(&executable));
    let result = execute(None, &executable);
    assert_eq!(result.status.code(), Some(42), "{result:?}");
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
    let export = temp.0.join("exports.map");
    fs::write(&export, "{ global: answer; outside; local: *; };\n").unwrap();
    link_dso(target.emulation, &member, &export, &lib);
    let format = if target.machine == 243 {
        "elf64-littleriscv"
    } else {
        "elf64-littleaarch64"
    };
    fs::write(
        temp.0.join("libfixture_link.so"),
        format!("OUTPUT_FORMAT({format})\nGROUP(libfixture.so)\n"),
    )
    .unwrap();

    let executable = temp.0.join("fixture");
    ok(Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg(format!("-m{}", target.emulation))
        .args([
            "-X",
            "--no-add-needed",
            "-pie",
            "--dynamic-linker",
            loader,
            "-o",
        ])
        .arg(&executable)
        .arg(main)
        .arg("-L")
        .arg(&temp.0)
        .arg("-lfixture_link"));
    let image = fs::read(&executable).unwrap();
    assert_eq!(&image[16..18], &3u16.to_le_bytes());
    assert_eq!(&image[18..20], &target.machine.to_le_bytes());
    let result = execute(runner, &executable);
    assert_eq!(result.status.code(), Some(42), "{result:?}");
}

fn link_dso(emulation: &str, object: &Path, export: &Path, output: &Path) {
    ok(Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "-m",
            emulation,
            "-shared",
            "--gc-sections",
            "-soname",
            "libfixture.so",
            "--version-script",
        ])
        .arg(export)
        .arg("-o")
        .arg(output)
        .arg(object));
}

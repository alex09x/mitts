/*
 * Mitts Build — execute Linux ELF output for RISC-V and AArch64
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(target_os = "linux")]

#[path = "elf_static_targets/a53.rs"]
mod a53;
#[path = "elf_static_targets/arithmetic.rs"]
mod arithmetic;
#[path = "elf_static_targets/target_pie.rs"]
mod target_pie;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Target {
    triple: &'static str,
    emulation: &'static str,
    wrong_emulation: &'static str,
    machine: u16,
    native: bool,
    runner: &'static str,
    cc_flags: &'static [&'static str],
}

const RISCV64: Target = Target {
    triple: "riscv64-linux-gnu",
    emulation: "elf64lriscv",
    wrong_emulation: "aarch64linux",
    machine: 243,
    native: cfg!(target_arch = "riscv64"),
    runner: "MITTS_LINK_TEST_RISCV64_RUNNER",
    cc_flags: &["-mabi=lp64d", "-march=rv64gc", "-mno-relax"],
};

const ARM64: Target = Target {
    triple: "aarch64-linux-gnu",
    emulation: "aarch64linux",
    wrong_emulation: "elf64lriscv",
    machine: 183,
    native: cfg!(target_arch = "aarch64"),
    runner: "MITTS_LINK_TEST_AARCH64_RUNNER",
    cc_flags: &[],
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "mitts-link-static-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create test directory: {error}"),
            }
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn riscv64_links_static_calls_got_and_pcrel_pairs() {
    let entry = r#"
        .option norvc
        .globl _start
    _start:
        call answer
        li a7, 93
        ecall
    "#;
    let archive = r#"
        .option norvc
        .globl answer
    answer:
    .Ldirect:
        auipc t0, %pcrel_hi(value)
        lw t1, %pcrel_lo(.Ldirect)(t0)
    .Lgot:
        auipc t2, %got_pcrel_hi(pointer)
        ld t2, %pcrel_lo(.Lgot)(t2)
        ld t2, 0(t2)
        lw a0, 0(t2)
        add a0, a0, t1
        ret
        .section .rodata,"a"
        .p2align 2
    value:
        .word 21
        .section .data.pointer,"aw"
        .p2align 3
    pointer:
        .dword value
    "#;
    link_and_run(RISCV64, entry, archive, 0);
}

#[test]
fn riscv64_realigns_code_and_resolves_shifted_symbols() {
    let entry = r#"
        .p2align 3
        .globl _start
    _start:
        .cfi_startproc
        call answer
        lla t0, .Laligned
        andi t0, t0, 15
        add a0, a0, t0
        li a7, 93
        ecall
        .p2align 4
    .Laligned:
        nop
        .cfi_endproc
    "#;
    let archive = r#"
        .p2align 3
        .globl answer
    answer:
        .cfi_startproc
        li a0, 42
        ret
        .cfi_endproc
    "#;
    let target = Target {
        cc_flags: &["-mabi=lp64d", "-march=rv64gc", "-mrelax"],
        ..RISCV64
    };
    link_and_run(target, entry, archive, 2);
}

#[test]
fn aarch64_links_static_calls_got_and_page_offsets() {
    let entry = r#"
        .globl _start
    _start:
        .cfi_startproc
        bl answer
        mov x8, #93
        svc #0
        .cfi_endproc
    "#;
    let archive = r#"
        .globl answer
    answer:
        .cfi_startproc
        adrp x1, value
        ldr w2, [x1, :lo12:value]
        adrp x1, :got:pointer
        ldr x1, [x1, :got_lo12:pointer]
        ldr x1, [x1]
        ldr w0, [x1]
        add w0, w0, w2
        ret
        .cfi_endproc
        .section .rodata,"a"
        .p2align 2
    value:
        .word 21
        .section .data.pointer,"aw"
        .p2align 3
    pointer:
        .xword value
    "#;
    link_and_run(ARM64, entry, archive, 2);
}

fn link_and_run(target: Target, entry: &str, archive: &str, frames: u32) {
    let runner = std::env::var_os(target.runner);
    if !target.native && runner.is_none() {
        return;
    }
    let temp = Temp::new();
    let main = assemble(&temp.0, &target, "entry", entry);
    let member = assemble(&temp.0, &target, "member", archive);
    let library = temp.0.join("libfixture.a");
    ok(Command::new("ar").arg("crs").arg(&library).arg(member));

    let executable = temp.0.join("fixture");
    let link = |emulation: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command
            .args(["-m", emulation, "--gc-sections", "-static", "-o"])
            .arg(&executable)
            .arg(&main)
            .arg("-L")
            .arg(&temp.0)
            .arg("-lfixture");
        command
    };
    ok(&mut link(target.emulation));
    let image = fs::read(&executable).unwrap();
    assert_eq!(
        u16::from_le_bytes(image[18..20].try_into().unwrap()),
        target.machine
    );
    if target.machine == 243 {
        let flags = u32::from_le_bytes(image[48..52].try_into().unwrap());
        assert_eq!(flags & 6, 4, "preserve the double-float ABI");
    }
    assert_eq!(frame_count(&image), frames);
    let output = execute(runner, &executable);
    assert_eq!(output.status.code(), Some(42), "{output:?}");

    let wrong = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["-m", target.wrong_emulation, "-o"])
        .arg(&executable)
        .arg(&main)
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("ELF input, found"));
    assert_eq!(fs::read(executable).unwrap(), image);
}

fn frame_count(image: &[u8]) -> u32 {
    let start = u64::from_le_bytes(image[32..40].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(image[56..58].try_into().unwrap()) as usize;
    for header in image[start..start + count * 56].as_chunks::<56>().0 {
        if u32::from_le_bytes(header[..4].try_into().unwrap()) == 0x6474_e550 {
            let offset = u64::from_le_bytes(header[8..16].try_into().unwrap()) as usize;
            return u32::from_le_bytes(image[offset + 8..offset + 12].try_into().unwrap());
        }
    }
    0
}

fn assemble(root: &Path, target: &Target, name: &str, source: &str) -> PathBuf {
    let assembly = root.join(format!("{name}.s"));
    let object = root.join(format!("{name}.o"));
    fs::write(&assembly, source).unwrap();
    let mut command = if target.native {
        Command::new("cc")
    } else {
        let mut command = Command::new("clang");
        command.arg(format!("--target={}", target.triple));
        command
    };
    ok(command
        .args(target.cc_flags)
        .args(["-c", "-o"])
        .arg(&object)
        .arg(assembly));
    object
}

fn execute(runner: Option<OsString>, executable: &Path) -> Output {
    let mut command = if let Some(runner) = runner {
        let mut command = Command::new(runner);
        command.arg(executable);
        command
    } else {
        Command::new(executable)
    };
    command
        .env("LD_LIBRARY_PATH", executable.parent().unwrap())
        .output()
        .unwrap()
}

fn ok(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
}

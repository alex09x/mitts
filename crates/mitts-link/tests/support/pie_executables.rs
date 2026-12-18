/*
 * Mitts Link — ELF PIE execution and relocation tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::Command;

#[path = "exception_frames.rs"]
mod exception_frames;
#[path = "export_dynamic.rs"]
mod export_dynamic;
#[path = "shared_imports.rs"]
mod shared_imports;
#[path = "startup_crt.rs"]
mod startup_crt;
#[path = "thread_local.rs"]
mod thread_local;

#[test]
fn loader_fixes_got_and_data_pointers_in_a_pie() {
    let dir = Temp::new();
    let input = dir.assemble(
        "pie",
        r#"
        .text
        .globl _start
        _start:
        .cfi_startproc
            lea payload+3(%rip), %rax
            mov pointer@GOTPCREL(%rip), %rcx
            cmp (%rcx), %rax
            jne fail
            movb $76, ordinary(%rip)
            cmpb $76, ordinary(%rip)
            jne fail
            cmpb $42, (%rax)
            jne fail
            xor %edi, %edi
            jmp done
        fail:
            mov $18, %edi
        done:
            mov $60, %eax
            syscall
        .cfi_endproc

        .section .bss.ordinary,"aw",@nobits
        ordinary: .zero 1
        .section .rodata.payload,"a",@progbits
        payload: .byte 0, 1, 2, 42
        .section .data.rel.ro.pointer,"aw",@progbits
        .globl pointer
        pointer: .quad payload+3
        "#,
    );
    let inputs = [input];
    let loader = interpreter();
    let executable = dir.0.join("a.out");
    let reference = dir.0.join("reference");
    ok(dir
        .link(&inputs)
        .args(["-pie", "--gc-sections", "--dynamic-linker", &loader]));
    ok(Command::new("ld")
        .args([
            "-pie",
            "--gc-sections",
            "--eh-frame-hdr",
            "--no-relax",
            "--dynamic-linker",
            &loader,
            "-o",
        ])
        .arg(&reference)
        .args(&inputs));
    let expected = ok(&mut Command::new(reference));
    let actual = ok(&mut Command::new(&executable));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);

    let elf = readelf(&["-W", "-h", "-l", "-d", "-r"], &executable);
    for marker in [
        "DYN (Position-Independent Executable",
        "INTERP",
        "PHDR",
        "DYNAMIC",
        "GNU_RELRO",
        "GNU_EH_FRAME",
    ] {
        assert!(elf.contains(marker), "{marker} missing from:\n{elf}");
    }
    assert_eq!(elf.matches("R_X86_64_RELATIVE").count(), 2, "{elf}");
    assert!(!elf.contains("TEXTREL"), "{elf}");
    let bytes = fs::read(&executable).unwrap();
    ok(dir
        .link(&inputs)
        .args(["-pie", "--gc-sections", "--dynamic-linker", &loader]));
    assert_eq!(fs::read(executable).unwrap(), bytes);
}

#[test]
fn replays_moved_pc_relative_and_got_references_in_a_pie() {
    let dir = Temp::new();
    let loader = interpreter();
    let state = dir.0.join("layout");
    let assemble = |extra: &str| {
        dir.assemble(
            "edited_pie",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                mov payload@GOTPCREL(%rip),%rax
                lea payload(%rip),%rcx
                {extra}
                cmp %rax,%rcx
                jne 1f
                movzbl (%rax),%edi
                jmp 2f
            1:
                xor %edi,%edi
            2:
                mov $60,%eax
                syscall
                .org _start+80,0x90
                .section .rodata.payload,"a",@progbits
                .globl payload
            payload:
                .byte 42
                "#,
            ),
        )
    };
    let relink = |input: &std::path::PathBuf| {
        ok(dir
            .link(std::slice::from_ref(input))
            .env("MITTS_LINK_TRACE", "1")
            .args([
                "-pie",
                "--gc-sections",
                "--dynamic-linker",
                &loader,
                "--incremental-state",
            ])
            .arg(&state))
        .stdout
    };
    assert!(relink(&assemble("")).is_empty());
    let changed = assemble("nop\nmov payload@GOTPCREL(%rip),%rax");
    assert!(String::from_utf8_lossy(&relink(&changed)).contains("reused incremental layout"));
    let full = dir.0.join("full");
    ok(dir
        .link(&[changed])
        .args(["-pie", "--gc-sections", "--dynamic-linker", &loader, "-o"])
        .arg(&full));
    let executable = dir.0.join("a.out");
    assert_eq!(fs::read(&executable).unwrap(), fs::read(full).unwrap());
    assert_eq!(Command::new(executable).status().unwrap().code(), Some(42));
}

#[test]
fn links_a_guarded_plt_call_to_an_unresolved_weak_function_in_a_pie() {
    let dir = Temp::new();
    let input = dir.assemble(
        "weak_call",
        r#"
        .weak optional
        .weak absent
        .globl _start
        _start:
            cmpq $0, absolute_weak64(%rip)
            jne fail
            cmpl $0, absolute_weak32(%rip)
            jne fail
            xor %edi, %edi
            mov optional@GOTPCREL(%rip), %rax
            cmp callback(%rip), %rax
            jne fail
            test %rax, %rax
            jz skip
            call optional@PLT
            mov %eax, %edi
        skip:
            mov $60, %eax
            syscall
            jmp optional@PLT
        fail:
            mov $99, %edi
            mov $60, %eax
            syscall
        .section .rodata
        absolute_weak64:
            .quad absent
        absolute_weak32:
            .long absent
        .data
        callback:
            .quad optional
        "#,
    );
    let provider = dir.assemble(
        "provider",
        r#"
        .text
        .globl optional
        .type optional,@function
        optional:
            mov $42, %eax
            ret
        .size optional, .-optional
        .section .note.GNU-stack,"",@progbits
        "#,
    );
    let loader = interpreter();
    let exe = dir.0.join("a.out");
    ok(dir
        .link(&[input])
        .args(["-pie", "--dynamic-linker", &loader]));
    let library = dir.0.join("liboptional.so");
    ok(dir
        .link(&[provider])
        .args(["-shared", "-soname", "liboptional.so", "-o"])
        .arg(&library));

    let symbols = ok(Command::new("readelf").args(["-W", "--dyn-syms"]).arg(&exe));
    let symbols = String::from_utf8_lossy(&symbols.stdout);
    assert!(
        symbols.lines().any(|line| line.contains("WEAK")
            && line.contains("UND")
            && line.ends_with(" optional")),
        "{symbols}"
    );
    let relocations = ok(Command::new("readelf").args(["-W", "-r"]).arg(&exe));
    let relocations = String::from_utf8_lossy(&relocations.stdout);
    assert!(
        relocations
            .lines()
            .any(|line| line.contains("R_X86_64_GLOB_DAT") && line.contains("optional")),
        "{relocations}"
    );

    assert_eq!(Command::new(&exe).status().unwrap().code(), Some(0));
    let preloaded = Command::new(&exe)
        .env("LD_PRELOAD", &library)
        .status()
        .unwrap();
    assert_eq!(preloaded.code(), Some(42));
}

#[test]
fn refuses_a_read_only_pointer_to_a_runtime_weak_symbol() {
    let dir = Temp::new();
    let input = dir.assemble(
        "mixed_weak",
        r#"
        .weak optional
        .globl _start
        _start:
            mov optional@GOTPCREL(%rip), %rax
            xor %edi, %edi
            mov $60, %eax
            syscall
        .section .rodata
            .quad optional
        "#,
    );
    let loader = interpreter();
    let error = dir
        .link(&[input])
        .args(["-pie", "--dynamic-linker", &loader])
        .output()
        .unwrap();
    assert!(!error.status.success());
    let diagnostic = String::from_utf8_lossy(&error.stderr);
    assert!(
        diagnostic.contains("cannot represent runtime weak symbol optional"),
        "{diagnostic}"
    );
}

#[test]
fn starts_a_pie_without_loader_relocations() {
    let dir = Temp::new();
    let input = dir.assemble(
        "no_relocations",
        ".globl _start\n_start: xor %edi, %edi\nmov $60, %eax\nsyscall\n",
    );
    let loader = interpreter();
    let exe = dir.0.join("a.out");
    ok(dir
        .link(&[input])
        .arg("--pie")
        .arg(format!("--dynamic-linker={loader}")));
    ok(&mut Command::new(&exe));
    assert!(!readelf(&["-W", "-d"], &exe).contains("(RELA)"));
}

#[test]
fn accepts_a_non_utf8_interpreter_path_with_either_argument_spelling() {
    let dir = Temp::new();
    let input = dir.assemble(
        "non_utf8_loader",
        ".globl _start\n_start: xor %edi, %edi\nmov $60, %eax\nsyscall\n",
    );
    let loader = OsString::from_vec(b"/lib64/loader-\xff.so".to_vec());
    let mut joined = b"--dynamic-linker=".to_vec();
    joined.extend_from_slice(loader.as_bytes());
    let exe = dir.0.join("a.out");
    ok(dir
        .link(std::slice::from_ref(&input))
        .args(["-pie", "--dynamic-linker"])
        .arg(&loader));
    let bytes = fs::read(&exe).unwrap();
    let interpreter_bytes = [loader.as_bytes(), b"\0"].concat();
    assert!(bytes
        .windows(interpreter_bytes.len())
        .any(|window| window == interpreter_bytes));
    ok(dir
        .link(&[input])
        .arg("-pie")
        .arg(OsString::from_vec(joined)));
    assert_eq!(fs::read(&exe).unwrap(), bytes);
}

#[test]
fn refuses_pie_fixups_that_would_produce_a_wrong_runtime_address() {
    let dir = Temp::new();
    let loader = interpreter();
    for (name, contents, expected) in [
        (
            "textrel",
            "_start: ret\n.quad _start",
            "PIE absolute address requires a writable load segment",
        ),
        (
            "absolute32",
            "_start: ret\n.data\n.long _start",
            "PIE cannot use a 32-bit absolute address of an image symbol",
        ),
        (
            "absolute_pc",
            "_start: ret\n.Lfield: .long 0\n.reloc .Lfield, R_X86_64_PC32, 1",
            "PIE PC-relative relocation requires an image symbol",
        ),
        (
            "overlap",
            "_start: ret\n.data\n.Lpointer: .quad _start\n.reloc .Lpointer+4, R_X86_64_32, 1",
            "relocation overlaps a PIE loader fixup",
        ),
        (
            "overlap_from_before",
            "_start: ret\n.data\n.long 0\n.Lpointer: .quad _start\n.reloc .Lpointer-2, R_X86_64_32, 1",
            "relocation overlaps a PIE loader fixup",
        ),
    ] {
        let input = dir.assemble(name, &format!(".globl _start\n{contents}\n"));
        let output = dir
            .link(&[input])
            .args(["-pie", "--dynamic-linker", &loader])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{name} succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{name}: {stderr}");
        assert!(!dir.0.join("a.out").exists());
    }
}

fn interpreter() -> String {
    let headers = readelf(&["-W", "-l"], &std::env::current_exe().unwrap());
    if let Some(path) = headers.lines().find_map(|line| {
        line.trim()
            .strip_prefix("[Requesting program interpreter: ")?
            .strip_suffix(']')
    }) {
        return path.to_owned();
    }
    ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-musl-x86_64.so.1"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .expect("an x86-64 Linux ELF interpreter is required for this test")
        .to_owned()
}

fn readelf(args: &[&str], file: &Path) -> String {
    let output = ok(Command::new("readelf")
        .env("LC_ALL", "C")
        .args(args)
        .arg(file));
    String::from_utf8(output.stdout).unwrap()
}

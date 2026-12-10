/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "support/archive_edges.rs"]
mod archive_edges;
#[path = "support/extended_sections.rs"]
mod extended_sections;
#[path = "support/got_relocations.rs"]
mod got_relocations;
#[path = "support/incremental.rs"]
mod incremental;
#[path = "support/library_options.rs"]
mod library_options;
#[path = "support/parallel_relocations.rs"]
mod parallel_relocations;
#[path = "support/pie_executables.rs"]
mod pie_executables;
#[path = "support/section_gc.rs"]
mod section_gc;
#[path = "support/section_groups.rs"]
mod section_groups;
#[path = "support/shared_output.rs"]
mod shared_output;
#[path = "support/unwind_frames.rs"]
mod unwind_frames;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "mitts-link-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("create {}: {e}", path.display()),
            }
        }
    }

    fn assemble(&self, name: &str, source: &str) -> PathBuf {
        let asm = self.0.join(format!("{name}.s"));
        let obj = self.0.join(format!("{name}.o"));
        fs::write(&asm, source).unwrap();
        ok(Command::new("cc").args(["-c", "-o"]).arg(&obj).arg(&asm));
        obj
    }

    fn link(&self, objects: &[PathBuf]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command.arg("-o").arg(self.0.join("a.out")).args(objects);
        command
    }

    fn archive(&self, name: &str, options: &str, members: &[PathBuf]) -> PathBuf {
        let path = self.0.join(name);
        ok(Command::new("ar").arg(options).arg(&path).args(members));
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ok(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn links_cross_object_code_read_only_data_and_zero_filled_data() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .text
        .globl _start
    _start:
        leaq zeroes(%rip), %rax
        cmpq $0, (%rax)
        jne failure
        movq $5, (%rax)
        movq helper_ptr(%rip), %r11
        call *%r11
        addq zeroes(%rip), %rax
        cmpq $42, %rax
        jne failure
        mov $1, %eax
        mov $1, %edi
        leaq message(%rip), %rsi
        mov $12, %edx
        syscall
        xor %edi, %edi
        jmp exit
    failure:
        mov $17, %edi
    exit:
        mov $60, %eax
        syscall

        .data
        .align 8
    helper_ptr:
        .quad helper

        .bss
        .align 8
    zeroes:
        .zero 8192
        .section .note.GNU-stack,"",@progbits
    "#,
    );
    let helper = dir.assemble(
        "helper",
        r#"
        .globl helper
        .globl inner
        .globl message
        .text
    helper:
        call inner@PLT
        ret
    inner:
        mov $37, %eax
        ret
        .section .rodata
    message:
        .ascii "link worked\n"
        .section .note.GNU-stack,"",@progbits
    "#,
    );
    let obj = [start, helper];
    ok(&mut dir.link(&obj));
    let first = fs::read(dir.0.join("a.out")).unwrap();
    assert_eq!(
        ok(&mut Command::new(dir.0.join("a.out"))).stdout,
        b"link worked\n"
    );
    assert!(first.len() < 3 * 4096);
    ok(&mut dir.link(&obj));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), first);
}

#[test]
fn failure_preserves_existing_output() {
    let dir = Temp::new();
    let start = dir.assemble("start", ".globl _start\n_start: call missing\n");
    fs::write(dir.0.join("a.out"), b"previous output").unwrap();
    let result = dir.link(&[start]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("undefined symbol missing"));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), b"previous output");
}

#[test]
fn reports_duplicate_and_unsupported_inputs() {
    let dir = Temp::new();
    let first = dir.assemble("first", ".globl _start\n_start: ret\n");
    let second = dir.assemble("second", ".globl _start\n_start: ret\n");
    let result = dir.link(&[first.clone(), second]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("duplicate symbol _start"));
    let result = dir.link(&[first]).arg("-pie").output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("-pie requires an absolute"));
    assert!(!dir.0.join("a.out").exists());
}

#[test]
fn rejects_truncated_input_and_unsupported_relocation() {
    let dir = Temp::new();
    let truncated = dir.0.join("truncated.o");
    fs::write(&truncated, b"\x7fELF\x02\x01\x01").unwrap();
    let result = dir.link(&[truncated]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("truncated ELF data"));

    let unsupported = dir.assemble(
        "unsupported",
        ".globl _start\n_start: ret\n.Lsize: .long 0\n.reloc .Lsize, R_X86_64_SIZE32, _start\n",
    );
    let result = dir.link(&[unsupported]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported x86-64 relocation"));
    assert!(!dir.0.join("a.out").exists());
}

#[test]
fn relocates_null_symbols_and_negative_full_width_values() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
    _start:
        mov $1, %edi
        cmpq $-1, absolute64(%rip)
        jne done
        movslq signed32(%rip), %rax
        cmpq $-1, %rax
        jne done
        leaq relative64(%rip), %rax
        negq %rax
        cmpq relative64(%rip), %rax
        jne done
        xor %edi, %edi
    done:
        mov $60, %eax
        syscall
        .section .rodata
    absolute64:
        .reloc absolute64, R_X86_64_64, -1
        .quad 0
    signed32:
        .reloc signed32, R_X86_64_32S, minus_one
        .long 0
    relative64:
        .reloc relative64, R_X86_64_PC64, 0
        .quad 0
    "#,
    );
    let symbol = dir.assemble("absolute", ".globl minus_one\n.set minus_one, -1\n");
    ok(&mut dir.link(&[start, symbol]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn rejects_non_loadable_entry_without_a_panic() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "entry",
        r#".section .non_loadable,"x",@progbits
            .globl _start
        _start:
            ret
        "#,
    );
    let result = dir.link(&[entry]).output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("entry _start is outside executable code"),
        "{stderr}"
    );
}

#[test]
fn links_an_object_without_symbols_and_respects_umask() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: mov $60, %eax\nxor %edi, %edi\nsyscall\n",
    );
    let data = dir.assemble(
        "data",
        ".section .rodata\n.globl disposable\ndisposable: .ascii \"symbol-free section sentinel\"\n",
    );
    let stripped = dir.0.join("stripped.o");
    ok(Command::new("objcopy")
        .arg("--strip-all")
        .arg(data)
        .arg(&stripped));
    let output = dir.0.join("a.out");
    ok(Command::new("sh")
        .args([
            "-c",
            "umask 077; exec \"$@\"",
            "sh",
            env!("CARGO_BIN_EXE_mitts-link"),
            "-o",
        ])
        .arg(&output)
        .arg(start)
        .arg(stripped));
    assert_eq!(
        fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let sentinel = b"symbol-free section sentinel";
    assert!(fs::read(&output)
        .unwrap()
        .windows(sentinel.len())
        .any(|w| w == sentinel));
    ok(&mut Command::new(output));
}

#[test]
fn archive_selects_transitive_members_without_pulling_weak_or_unused_code() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        .weak optional
    _start:
        call front
        cmp $42, %eax
        jne failure
        cmpq $0, optional_address(%rip)
        jne failure
        xor %edi, %edi
        jmp exit
    failure:
        mov $1, %edi
    exit:
        mov $60, %eax
        syscall
        .data
    optional_address:
        .quad optional
    "#,
    );
    let tail = dir.assemble(
        "earlier_archive_member_with_long_name",
        ".globl tail\ntail: mov $41, %eax\nret\n",
    );
    let front = dir.assemble("front", ".globl front\nfront: call tail\ninc %eax\nret\n");
    let unused = dir.assemble(
        "unused",
        ".globl unused\nunused: call unresolved_if_extracted\nret\n",
    );
    let optional = dir.assemble(
        "optional",
        ".globl optional\noptional: call unresolved_if_extracted\nret\n",
    );
    let archive = dir.archive("libtest.a", "rcs", &[tail, unused, optional, front]);
    ok(&mut dir.link(&[start, archive]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn does_not_revisit_an_archive_unless_it_appears_again() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call leaf\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let leaf = dir.assemble("leaf", ".globl leaf\nleaf: xor %eax, %eax\nret\n");
    let archive = dir.archive("libleaf.a", "rcs", &[leaf]);
    let result = dir
        .link(&[archive.clone(), start.clone()])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("undefined symbol leaf"));
    ok(&mut dir.link(&[archive.clone(), start, archive]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn rejects_thin_and_unindexed_archives() {
    let dir = Temp::new();
    let object = dir.assemble("object", ".globl _start\n_start: ret\n");
    for (options, diagnostic) in [
        ("rcsT", "thin archives are unsupported"),
        ("rcS", "archive has no GNU symbol index"),
    ] {
        let archive = dir.archive(
            &format!("lib{options}.a"),
            options,
            std::slice::from_ref(&object),
        );
        let result = dir.link(&[archive]).output().unwrap();
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(diagnostic), "{stderr}");
    }
}

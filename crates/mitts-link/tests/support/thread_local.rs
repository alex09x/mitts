/*
 * Mitts Link — AMD64 local and dynamic TLS execution tests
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
fn isolates_initialized_zeroed_and_imported_tls_per_thread() {
    let Some(libc) = compiler_file("libc.so.6") else {
        eprintln!("TLS execution test requires glibc");
        return;
    };
    let dir = Temp::new();
    let library = dir.0.join("libttls.so");
    let provider = dir.0.join("provider.c");
    fs::write(
        &provider,
        r#"
        __thread volatile int plugin_ie = 7;
        __thread volatile int plugin_gd = 9;
        extern __thread volatile int from_executable;
        int read_export(void) { return from_executable; }
        "#,
    )
    .unwrap();
    ok(Command::new("cc")
        .args(["-shared", "-fPIC", "-Wl,-soname,libttls.so", "-o"])
        .arg(&library)
        .arg(provider));
    let source = dir.0.join("main.c");
    fs::write(
        &source,
        r#"
        #include <pthread.h>
        #include <stdio.h>

        extern __thread volatile int plugin_ie __attribute__((tls_model("initial-exec")));
        extern __thread volatile int plugin_gd __attribute__((tls_model("global-dynamic")));
        extern int read_export(void);
        extern int read_tls_initial_exec(void);
        static __thread volatile int initialized __attribute__((aligned(32),tls_model("local-exec"))) = 11;
        static __thread volatile int zeroed __attribute__((tls_model("local-dynamic")));
        __thread volatile int own_general __attribute__((tls_model("global-dynamic"))) = 17;
        __thread volatile int from_executable __attribute__((tls_model("local-exec"))) = 23;

        static int has_initial_values(void) {
            return initialized == 11 && zeroed == 0 && own_general == 17
                && plugin_ie == 7 && plugin_gd == 9 && read_export() == 23
                && read_tls_initial_exec() == 26;
        }

        static void *worker(void *failed) {
            if (!has_initial_values())
                return failed;
            initialized = 31;
            zeroed = 32;
            own_general = 33;
            plugin_ie = 34;
            plugin_gd = 35;
            from_executable = 36;
            return read_export() == 36 && read_tls_initial_exec() == 68 ? 0 : failed;
        }

        int main(void) {
            pthread_t thread;
            void *result;
            if (!has_initial_values())
                return 1;
            initialized = 41;
            zeroed = 42;
            own_general = 43;
            plugin_ie = 44;
            plugin_gd = 45;
            from_executable = 46;
            if (pthread_create(&thread, 0, worker, &thread) || pthread_join(thread, &result) || result)
                return 2;
            if (initialized != 41 || zeroed != 42 || own_general != 43
                    || plugin_ie != 44 || plugin_gd != 45 || read_export() != 46
                    || read_tls_initial_exec() != 88)
                return 3;
            return puts("thread-local storage is isolated") < 0;
        }
        "#,
    ).unwrap();
    let main = dir.0.join("main.o");
    ok(Command::new("cc")
        .args([
            "-c",
            "-O2",
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-o",
        ])
        .arg(&main)
        .arg(source));
    let relocations = readelf(&["-W", "-r"], &main);
    for kind in ["TPOFF32", "GOTTPOFF", "TLSGD", "TLSLD", "DTPOFF32"] {
        assert!(
            relocations.contains(kind),
            "{kind} missing from input:\n{relocations}"
        );
    }
    // The same executable and shared-library symbols also have TLSGD slots.
    let mixed_models = dir.assemble(
        "mixed_models",
        r#"
        .text
        .globl read_tls_initial_exec
        .type read_tls_initial_exec,@function
        read_tls_initial_exec:
            mov own_general@GOTTPOFF(%rip),%rax
            mov plugin_gd@GOTTPOFF(%rip),%rdx
            mov %fs:(%rax),%eax
            add %fs:(%rdx),%eax
            ret
        .section .note.GNU-stack,"",@progbits
        "#,
    );
    assert_eq!(
        readelf(&["-W", "-r"], &mixed_models)
            .matches("GOTTPOFF")
            .count(),
        2
    );
    let loader = interpreter();
    let inputs = [
        compiler_file("Scrt1.o").expect("glibc startup object"),
        compiler_file("crti.o").expect("CRT prologue"),
        compiler_file("crtbeginS.o").expect("compiler startup object"),
        main,
        mixed_models,
        library,
        libc,
        PathBuf::from(&loader),
        compiler_file("crtendS.o").expect("compiler finalization object"),
        compiler_file("crtn.o").expect("CRT epilogue"),
    ];
    let reference = dir.0.join("reference");
    let native = dir.0.join("a.out");
    let flags = ["-pie", "--dynamic-linker", &loader, "--gc-sections"];
    ok(Command::new("ld")
        .args(flags)
        .arg("-o")
        .arg(&reference)
        .args(&inputs));
    ok(dir.link(&inputs).args(flags));
    let expected = ok(Command::new(&reference).env("LD_LIBRARY_PATH", &dir.0));
    let actual = ok(Command::new(&native).env("LD_LIBRARY_PATH", &dir.0));
    assert_eq!(actual.stdout, b"thread-local storage is isolated\n");
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    let dynamic = readelf(&["-W", "-l", "-r", "--dyn-syms"], &native);
    for marker in [
        " TLS ",
        "R_X86_64_DTPMOD64",
        "R_X86_64_DTPOFF64",
        "R_X86_64_TPOFF64",
        "from_executable",
    ] {
        assert!(
            dynamic.contains(marker),
            "{marker} missing from native output:\n{dynamic}"
        );
    }
    let old = fs::read(&native).unwrap();
    ok(dir.link(&inputs).args(flags));
    assert_eq!(fs::read(native).unwrap(), old);
}

#[test]
fn tls_sections_take_precedence_over_other_named_sections() {
    let dir = Temp::new();
    let object = dir.assemble(
        "custom_tls_names",
        r#"
        .text
        .globl _start
        _start:
            movabs $second@dtpoff,%rax
            cmp $4,%rax
            jne failed
            mov %fs:first@tpoff,%edi
            add %fs:second@tpoff,%edi
            jmp done
        failed:
            mov $1,%edi
        done:
            mov $60,%eax
            syscall
        .section .data.rel.ro.tls_value,"awT",@progbits
        .balign 4
        first: .long 11
        .section .tm_clone_table,"awT",@progbits
        .balign 4
        second: .long 31
        "#,
    );
    let loader = interpreter();
    ok(dir
        .link(&[object])
        .args(["-pie", "--dynamic-linker", &loader, "--gc-sections"]));
    let status = Command::new(dir.0.join("a.out")).status().unwrap();
    assert_eq!(status.code(), Some(42));
}

#[test]
fn local_exec_accepts_tls_section_symbols() {
    let dir = Temp::new();
    let object = dir.assemble(
        "tls_section_symbol",
        r#"
        .globl _start, global_tls
        .text
        _start:
            mov %fs:0,%edi
            .reloc .-4, R_X86_64_TPOFF32, .tdata
            add %fs:0,%edi
            .reloc .-4, R_X86_64_TPOFF32, global_tls
            mov $60,%eax
            syscall
        .section .tdata,"awT",@progbits
        .balign 4
        .long 11
        global_tls: .long 31
        "#,
    );
    let loader = interpreter();
    ok(dir
        .link(&[object])
        .args(["-pie", "--dynamic-linker", &loader, "--gc-sections"]));
    let status = Command::new(dir.0.join("a.out")).status().unwrap();
    assert_eq!(status.code(), Some(42));
}

#[test]
fn unresolved_weak_initial_exec_tls_gets_a_zero_got_slot() {
    let dir = Temp::new();
    let object = dir.assemble(
        "weak_tls",
        r#"
        .globl _start
        .weak absent_tls
        .type absent_tls,@tls_object
        _start:
            mov absent_tls@GOTTPOFF(%rip),%rdi
            mov $60,%eax
            syscall
        "#,
    );
    let loader = interpreter();
    let reference = dir.0.join("reference");
    let flags = ["-pie", "--dynamic-linker", &loader];
    ok(Command::new("ld")
        .args(flags)
        .arg("-o")
        .arg(&reference)
        .arg(&object));
    ok(dir.link(&[object]).args(flags));
    let expected = ok(&mut Command::new(reference));
    let actual = ok(&mut Command::new(dir.0.join("a.out")));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
}

#[test]
fn does_not_export_a_tls_address_to_an_ordinary_dso_reference() {
    let dir = Temp::new();
    let object = dir.assemble(
        "tls_export",
        ".globl _start\n_start: ret\n.section .tdata,\"awT\",@progbits\n.globl value\nvalue: .long 7\n",
    );
    let library_object = dir.assemble(
        "ordinary_dso",
        ".globl fnptr\nfnptr: mov value@GOTPCREL(%rip),%rax\nret\n",
    );
    let library = dir.0.join("libordinary.so");
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libordinary.so", "-o"])
        .arg(&library)
        .arg(library_object));
    let loader = interpreter();
    let failed = dir
        .link(&[object, library])
        .args(["-pie", "--dynamic-linker", &loader])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr)
        .contains("TLS type mismatch for executable export value"));
}

fn compiler_file(name: &str) -> Option<PathBuf> {
    let result = ok(Command::new("cc").arg(format!("-print-file-name={name}")));
    let path = PathBuf::from(String::from_utf8(result.stdout).ok()?.trim());
    path.is_file().then_some(path)
}

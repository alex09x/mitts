/*
 * Mitts Link — End-to-end C++ exception and cleanup test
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
fn rejects_an_fde_missing_its_advertised_lsda_pointer() {
    let dir = Temp::new();
    let input = dir.assemble(
        "missing_lsda",
        r#"
        .text
        .globl _start
        _start: ret
        .Lend:
        .section .eh_frame,"a",@progbits
        .Lcie:
        .long .Lcie_end - .Lcie_body
        .Lcie_body:
        .long 0
        .byte 1
        .asciz "zLR"
        .uleb128 1
        .sleb128 -8
        .byte 16,2,0x1b,0x1b,0x0c,7,8,0x90,1
        .Lcie_end:
        .long .Lfde_end - .Lfde_body
        .Lfde_body:
        .long .Lfde_body - .Lcie
        .long _start - .
        .long .Lend - _start
        .byte 0
        .Lfde_end:
        "#,
    );
    let failed = dir.link(&[input]).output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("unexpected FDE augmentation data"));
}

#[test]
fn unwinds_across_objects_and_runs_a_cleanup_through_lsda() {
    let Some(libc) = compiler_file("cc", "libc.so.6") else {
        eprintln!("exception-runtime test requires glibc");
        return;
    };
    let Some(libstdcxx) = compiler_file("c++", "libstdc++.so.6") else {
        eprintln!("exception-runtime test requires a GNU-compatible C++ toolchain");
        return;
    };
    let libgcc = compiler_file("cc", "libgcc_s.so.1").expect("C++ unwind library");
    let dir = Temp::new();
    let throwing = compile(
        &dir,
        "throw",
        r#"
        extern "C" int cleanup_count;
        struct Cleaner {
            ~Cleaner() { ++cleanup_count; }
        };
        extern "C" void raise_number() {
            Cleaner cleaner;
            throw 42;
        }
    "#,
    );
    let main = compile(
        &dir,
        "main",
        r#"
        #include <cstdio>
        extern "C" void raise_number();
        extern "C" {
        int cleanup_count;
        }
        int main() {
            try {
                raise_number();
            } catch (int value) {
                if (value == 42 && cleanup_count == 1)
                    return std::puts("exception and cleanup preserved") < 0;
            }
            return 9;
        }
    "#,
    );
    let inputs = [
        compiler_file("cc", "Scrt1.o").expect("glibc startup object"),
        compiler_file("cc", "crti.o").expect("CRT prologue"),
        compiler_file("cc", "crtbeginS.o").expect("compiler startup object"),
        main,
        throwing,
        libstdcxx,
        libgcc,
        libc,
        compiler_file("cc", "crtendS.o").expect("compiler finalization object"),
        compiler_file("cc", "crtn.o").expect("CRT epilogue"),
    ];
    let loader = interpreter();
    let reference = dir.0.join("reference");
    for options in [&[][..], &["--gc-sections"][..]] {
        ok(Command::new("ld")
            .args(["-pie", "--dynamic-linker", &loader, "--eh-frame-hdr", "-o"])
            .arg(&reference)
            .args(options)
            .args(&inputs));
        ok(dir
            .link(&inputs)
            .args(["-pie", "--dynamic-linker", &loader])
            .args(options));
        let executable = dir.0.join("a.out");
        let actual = ok(&mut Command::new(&executable));
        let expected = ok(&mut Command::new(&reference));
        assert_eq!(actual.stdout, b"exception and cleanup preserved\n");
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        assert!(readelf(&["-W", "-wf"], &executable).contains("\"zPLR\""));
    }
}

fn compile(dir: &Temp, name: &str, contents: &str) -> PathBuf {
    let source = dir.0.join(format!("{name}.cpp"));
    let object = dir.0.join(format!("{name}.o"));
    fs::write(&source, contents).unwrap();
    ok(Command::new("c++")
        .args([
            "-c",
            "-O2",
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-o",
        ])
        .arg(&object)
        .arg(source));
    object
}

fn compiler_file(compiler: &str, name: &str) -> Option<PathBuf> {
    let result = Command::new(compiler)
        .arg(format!("-print-file-name={name}"))
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8(result.stdout).ok()?.trim());
    (result.status.success() && path.is_file()).then_some(path)
}

/*
 * Mitts Link — Named library search and selection tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::fs;
use std::path::Path;
use std::process::{Command, ExitStatus};

#[path = "library_script_edges.rs"]
mod library_script_edges;

#[test]
fn named_libraries_use_directory_order_and_per_input_static_mode() {
    let dir = Temp::new();
    let start = entry(&dir);
    let provider = dir.assemble("answer", ".globl answer\nanswer: mov $17,%eax\nret\n");
    fs::create_dir(dir.0.join("first")).unwrap();
    fs::create_dir(dir.0.join("second")).unwrap();
    dir.archive("first/libchoice.a", "rcs", std::slice::from_ref(&provider));
    dir.archive("second/libchoice.a", "rcs", &[provider]);
    make_dso(&dir, "second/libchoice.so", "libchoice.so", "answer", 42);

    for (paths, mode, name, expected) in [
        (["first", "second"], "-Bdynamic", "-lchoice", 17),
        (["second", "first"], "-Bdynamic", "-lchoice", 42),
        (["second", "first"], "-Bstatic", "-lchoice", 17),
        (["second", "first"], "-Bdynamic", "-l:libchoice.a", 17),
    ] {
        let flags = [
            "-pie",
            "--dynamic-linker",
            loader(),
            mode,
            name,
            "-L",
            paths[0],
            "-L",
            paths[1],
        ];
        ok(Command::new("ld")
            .current_dir(&dir.0)
            .args(["-o", "reference"])
            .arg(&start)
            .args(flags));
        ok(dir
            .link(std::slice::from_ref(&start))
            .current_dir(&dir.0)
            .args(flags));
        assert_eq!(run(&dir, "reference").code(), Some(expected));
        assert_eq!(run(&dir, "a.out").code(), Some(expected));
    }
}

#[test]
fn strip_all_keeps_the_dynamic_symbols_a_pie_needs() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call answer@PLT\nmov %eax,%edi\nmov $60,%eax\nsyscall\n\
         .section .debug_info,\"\",@progbits\n.byte 0\n",
    );
    let inputs = [start];
    make_dso(&dir, "libanswer.so", "libanswer.so", "answer", 42);
    let flags = ["-pie", "--dynamic-linker", loader(), "-L.", "-lanswer"];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference", "--strip-all"])
        .args(&inputs)
        .args(flags));
    let expected = run(&dir, "reference").code();
    assert_eq!(expected, Some(42));
    for strip in ["--strip-all", "-s"] {
        ok(dir.link(&inputs).current_dir(&dir.0).args(flags).arg(strip));
        assert_eq!(run(&dir, "a.out").code(), expected);
        let listing = ok(Command::new("readelf")
            .args(["-W", "-S", "--dyn-syms"])
            .arg(dir.0.join("a.out")));
        let sections = String::from_utf8(listing.stdout).unwrap();
        assert!(sections.contains(".dynsym") && sections.contains(" answer"));
        assert!(!sections.contains(".symtab") && !sections.contains(".debug_info"));
    }
}

#[test]
fn search_continues_after_an_incompatible_shared_library() {
    let dir = Temp::new();
    let start = entry(&dir);
    fs::create_dir(dir.0.join("first")).unwrap();
    let source = dir.0.join("wrong.s");
    let object = dir.0.join("wrong.o");
    let shared = dir.0.join("first/libanswer.so");
    fs::write(&source, ".globl answer\nanswer: ret\n").unwrap();
    ok(Command::new("as")
        .args(["--32", "-o"])
        .arg(&object)
        .arg(source));
    ok(Command::new("ld")
        .args(["-m", "elf_i386", "-shared", "-o"])
        .arg(shared)
        .arg(&object));
    make_dso(&dir, "libanswer.so", "libanswer.so", "answer", 42);
    let flags = [
        "-pie",
        "--dynamic-linker",
        loader(),
        "-Lfirst",
        "-L.",
        "-lanswer",
    ];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir
        .link(std::slice::from_ref(&start))
        .current_dir(&dir.0)
        .args(flags));
    assert_eq!(run(&dir, "reference").code(), Some(42));
    assert_eq!(run(&dir, "a.out").code(), Some(42));

    dir.archive("first/libanswer.a", "rcs", &[object]);
    let answer = dir.assemble(
        "native_answer",
        ".globl answer\nanswer: mov $17,%eax\nret\n",
    );
    dir.archive("libanswer.a", "rcs", &[answer]);
    let flags = ["-Bstatic", "-Lfirst", "-L.", "-lanswer"];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir.link(&[start]).current_dir(&dir.0).args(flags));
    assert_eq!(run(&dir, "reference").code(), Some(17));
    assert_eq!(run(&dir, "a.out").code(), Some(17));
}

#[test]
fn system_style_input_scripts_rescan_archive_groups_and_skip_unused_dsos() {
    let dir = Temp::new();
    let start = entry(&dir);
    let a = dir.assemble("a", ".globl answer\nanswer: jmp step\n");
    let b = dir.assemble("b", ".globl step\nstep: jmp tail\n");
    let tail = dir.assemble("tail", ".globl tail\ntail: mov $42,%eax\nret\n");
    let unused = dir.assemble(
        "unused",
        ".globl unused_archive_member\nunused_archive_member: ret\n.section .rodata\n.zero 1048576\n",
    );
    dir.archive("lib first.a", "rcs", &[a, unused, tail]);
    dir.archive("libsecond.a", "rcs", &[b]);
    make_dso(&dir, "libunused.so", "libunused.so", "unused", 0);
    fs::write(
        dir.0.join("libchain.so"),
        "/* GNU ld script */\nOUTPUT_FORMAT(elf64-x86-64)\nINPUT (chain.inc)\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("chain.inc"),
        "GROUP (\"lib first.a\", libsecond.a AS_NEEDED (libunused.so))\n",
    )
    .unwrap();
    let flags = ["-L.", "-lchain"];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir.link(&[start]).current_dir(&dir.0).args(flags));
    for exe in ["reference", "a.out"] {
        assert_eq!(run(&dir, exe).code(), Some(42));
        let listing = ok(Command::new("readelf")
            .args(["-W", "-d"])
            .arg(dir.0.join(exe)));
        assert!(!String::from_utf8_lossy(&listing.stdout).contains("NEEDED"));
    }
}

#[test]
fn refuses_recursive_implicit_scripts_without_replacing_output() {
    let dir = Temp::new();
    let start = entry(&dir);
    fs::write(dir.0.join("first.so"), "INPUT (second.so)").unwrap();
    fs::write(dir.0.join("second.so"), "INPUT (first.so)").unwrap();
    let executable = dir.0.join("a.out");
    fs::write(&executable, b"previous link").unwrap();
    let result = dir
        .link(&[start])
        .current_dir(&dir.0)
        .arg("first.so")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("recursive"));
    assert_eq!(fs::read(executable).unwrap(), b"previous link");
}

#[test]
fn as_needed_retains_strong_providers_and_restores_mode_on_pop() {
    let dir = Temp::new();
    let start = entry(&dir);
    make_dso(&dir, "libanswer.so", "libanswer.so", "answer", 42);
    make_dso(&dir, "libignored.so", "libignored.so", "ignored", 0);
    make_dso(&dir, "libforced.so", "libforced.so", "forced", 0);
    let flags = [
        "-pie",
        "--dynamic-linker",
        loader(),
        "--no-as-needed",
        "--push-state",
        "--as-needed",
        "-lignored",
        "-lanswer",
        "--pop-state",
        "-lforced",
        "-L.",
    ];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir.link(&[start]).current_dir(&dir.0).args(flags));
    for exe in ["reference", "a.out"] {
        assert_eq!(run(&dir, exe).code(), Some(42));
        let listing = ok(Command::new("readelf")
            .args(["-W", "-d"])
            .arg(dir.0.join(exe)));
        let dynamic = String::from_utf8(listing.stdout).unwrap();
        assert!(dynamic.contains("[libanswer.so]"), "{dynamic}");
        assert!(dynamic.contains("[libforced.so]"), "{dynamic}");
        assert!(!dynamic.contains("[libignored.so]"), "{dynamic}");
    }
}

#[test]
fn a_discarded_shared_library_does_not_require_an_interpreter() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: xor %edi,%edi\nmov $60,%eax\nsyscall\n",
    );
    make_dso(&dir, "libunused.so", "libunused.so", "unused", 0);
    let flags = ["--as-needed", "-L.", "-lunused"];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir.link(&[start]).current_dir(&dir.0).args(flags));
    for exe in ["reference", "a.out"] {
        assert_eq!(run(&dir, exe).code(), Some(0));
        let listing = ok(Command::new("readelf")
            .args(["-W", "-d"])
            .arg(dir.0.join(exe)));
        assert!(!String::from_utf8_lossy(&listing.stdout).contains("NEEDED"));
    }
}

fn entry(dir: &Temp) -> std::path::PathBuf {
    dir.assemble(
        "start",
        ".globl _start\n_start: call answer@PLT\nmov %eax,%edi\nmov $60,%eax\nsyscall\n",
    )
}

fn make_dso(dir: &Temp, path: &str, soname: &str, symbol: &str, result: u8) {
    let object = dir.assemble(
        symbol,
        &format!(".globl {symbol}\n.type {symbol},@function\n{symbol}: mov ${result},%eax\nret\n"),
    );
    ok(Command::new("ld")
        .args(["-shared", "-soname", soname, "-o"])
        .arg(dir.0.join(path))
        .arg(object));
}

fn loader() -> &'static str {
    ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-musl-x86_64.so.1"]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .expect("ELF interpreter")
}

fn run(dir: &Temp, name: &str) -> ExitStatus {
    let library_path = std::env::join_paths([".", "first", "second"]).unwrap();
    Command::new(dir.0.join(name))
        .current_dir(&dir.0)
        .env("LD_LIBRARY_PATH", library_path)
        .status()
        .unwrap()
}

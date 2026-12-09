/*
 * Mitts Link — GNU library script and dynamic dependency regressions
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{entry, loader, make_dso, ok, run, Command, Temp};
use std::fs;

#[test]
fn a_large_archive_group_does_not_hold_every_file_open() {
    let dir = Temp::new();
    let start = entry(&dir);
    let large = dir.assemble(
        "unused",
        ".globl unused\nunused: ret\n.section .rodata\n.zero 1048576\n",
    );
    let archive = dir.archive("large.a", "rcs", &[large]);
    let answer = dir.assemble("answer", ".globl answer\nanswer: mov $42,%eax\nret\n");
    dir.archive("libanswer.a", "rcs", &[answer]);
    let mut group = String::from("GROUP (");
    for index in 0..40 {
        let name = format!("large-{index}.a");
        fs::hard_link(&archive, dir.0.join(&name)).unwrap();
        group.push_str(&format!("{name} "));
    }
    group.push_str("libanswer.a)");
    fs::write(dir.0.join("group.ld"), group).unwrap();
    let mut linker = dir.link(&[start]);
    linker.arg("group.ld");
    ok(Command::new("sh")
        .current_dir(&dir.0)
        .args(["-c", "ulimit -n 16 && exec \"$@\"", "sh"])
        .arg(linker.get_program())
        .args(linker.get_args()));
    assert_eq!(run(&dir, "a.out").code(), Some(42));
}

#[test]
fn script_accepts_utf8_at_the_end_of_its_header_probe() {
    let dir = Temp::new();
    let start = entry(&dir);
    let answer = dir.assemble("é", ".globl answer\nanswer: mov $42,%eax\nret\n");
    assert!(answer.is_file());
    fs::write(dir.0.join("script.ld"), "INPUT(\"é.o\")").unwrap();
    ok(dir.link(&[start]).current_dir(&dir.0).arg("script.ld"));
    assert_eq!(run(&dir, "a.out").code(), Some(42));
}

#[test]
fn relative_script_inputs_start_in_the_script_directory() {
    let dir = Temp::new();
    let start = entry(&dir);
    dir.assemble("same", ".globl answer\nanswer: mov $17,%eax\nret\n");
    fs::create_dir(dir.0.join("scripts")).unwrap();
    dir.assemble("scripts/same", ".globl answer\nanswer: mov $42,%eax\nret\n");
    fs::write(dir.0.join("scripts/input.ld"), "INPUT (same.o)\n").unwrap();
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .arg("scripts/input.ld"));
    ok(dir
        .link(&[start])
        .current_dir(&dir.0)
        .arg("scripts/input.ld"));
    for name in ["reference", "a.out"] {
        assert_eq!(run(&dir, name).code(), Some(42));
    }
}

#[test]
fn explicit_relro_requires_an_output_with_relro_support() {
    let dir = Temp::new();
    let object = dir.assemble("start", ".globl _start\n_start: ret\n");
    let result = dir.link(&[object]).args(["-z", "relro"]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("-z relro requires -pie"));
    assert!(!dir.0.join("a.out").exists());
}

#[test]
fn skips_a_script_for_a_different_target_and_preserves_quoted_filenames() {
    let dir = Temp::new();
    let start = entry(&dir);
    fs::create_dir(dir.0.join("wrong")).unwrap();
    fs::write(
        dir.0.join("wrong/libanswer.so"),
        "OUTPUT_FORMAT(elf32-i386) INPUT (missing.so)",
    )
    .unwrap();
    fs::write(dir.0.join("libanswer.so"), "INPUT (\"-lactual\")\n").unwrap();
    make_dso(&dir, "libreal.so", "libreal.so", "answer", 42);
    fs::hard_link(dir.0.join("libreal.so"), dir.0.join("-lactual")).unwrap();
    let flags = [
        "-pie",
        "--dynamic-linker",
        loader(),
        "-Lwrong",
        "-L.",
        "-lanswer",
    ];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir.link(&[start]).current_dir(&dir.0).args(flags));
    assert_eq!(run(&dir, "reference").code(), Some(42));
    assert_eq!(run(&dir, "a.out").code(), Some(42));
}

#[test]
fn as_needed_leaves_dso_only_dependencies_transitive() {
    let dir = Temp::new();
    let start = entry(&dir);
    make_dso(&dir, "libinner.so", "libinner.so", "inner", 42);
    let outer = dir.assemble(
        "outer",
        ".globl answer\n.type answer,@function\nanswer: jmp inner@PLT\n",
    );
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libouter.so", "-o"])
        .arg(dir.0.join("libouter.so"))
        .arg(outer)
        .arg("-L")
        .arg(&dir.0)
        .arg("-linner"));
    let flags = [
        "-pie",
        "--dynamic-linker",
        loader(),
        "--as-needed",
        "-L.",
        "-rpath-link",
        ".",
        "-louter",
        "-linner",
    ];
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(["-o", "reference"])
        .arg(&start)
        .args(flags));
    ok(dir
        .link(&[start])
        .current_dir(&dir.0)
        .args(&flags[..5])
        .args(&flags[7..]));
    for name in ["reference", "a.out"] {
        assert_eq!(run(&dir, name).code(), Some(42));
        let dynamic = ok(Command::new("readelf")
            .args(["-W", "-d"])
            .arg(dir.0.join(name)));
        let dynamic = String::from_utf8(dynamic.stdout).unwrap();
        assert!(dynamic.contains("[libouter.so]"), "{dynamic}");
        assert!(!dynamic.contains("[libinner.so]"), "{dynamic}");
    }
}

#[test]
fn a_weak_hidden_reference_does_not_veto_a_dsos_provider() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        r#"
        .globl _start
        .weak inner
        .hidden inner
        _start:
            mov inner@GOTPCREL(%rip), %rax
            test %rax,%rax
            jne fail
            call answer@PLT
            mov %eax,%edi
            jmp done
        fail: mov $99,%edi
        done: mov $60,%eax
            syscall
        "#,
    );
    make_dso(&dir, "libinner.so", "libinner.so", "inner", 42);
    let outer = dir.assemble(
        "outer",
        ".globl answer\n.type answer,@function\nanswer: jmp inner@PLT\n",
    );
    ok(Command::new("ld")
        .args(["-shared", "-soname", "libouter.so", "-o"])
        .arg(dir.0.join("libouter.so"))
        .arg(outer));
    for mode in ["--no-as-needed", "--as-needed"] {
        ok(dir
            .link(std::slice::from_ref(&start))
            .current_dir(&dir.0)
            .args([
                "-pie",
                "--dynamic-linker",
                loader(),
                mode,
                "-L.",
                "-louter",
                "-linner",
            ]));
        assert_eq!(run(&dir, "a.out").code(), Some(42));
        let dynamic = ok(Command::new("readelf")
            .args(["-W", "-d"])
            .arg(dir.0.join("a.out")));
        assert!(String::from_utf8_lossy(&dynamic.stdout).contains("[libinner.so]"));
    }
}

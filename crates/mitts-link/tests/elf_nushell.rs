// Mitts Build — ELF linking
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
use std::{fs, path::Path, process::Command};

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn assemble(dir: &Path, name: &str, text: &str) {
    fs::write(dir.join(format!("{name}.s")), text).unwrap();
    run(Command::new("cc").current_dir(dir).args([
        "-c",
        &format!("{name}.s"),
        "-o",
        &format!("{name}.o"),
    ]));
}
fn fixture(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("mitts-elf-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}
fn linker(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
    c.current_dir(dir).args([
        "-pie",
        "--dynamic-linker",
        "/lib64/ld-linux-x86-64.so.2",
        "--gc-sections",
        "-o",
        "out",
    ]);
    c
}

#[test]
fn runtime_search_path() {
    let d = fixture("rpath");
    fs::create_dir(d.join("lib")).unwrap();
    assemble(
        &d,
        "lib",
        ".text\n.global value\n.type value,@function\nvalue: mov $42,%eax; ret\n",
    );
    run(Command::new("cc").current_dir(&d).args([
        "-nostdlib",
        "-shared",
        "-Wl,-soname,libmitts_path.so",
        "-o",
        "lib/libmitts_path.so",
        "lib.o",
    ]));
    assemble(
        &d,
        "main",
        ".text\n.global _start\n_start: call value@PLT; mov %eax,%edi; mov $60,%eax; syscall\n",
    );
    for (flag, tag) in [
        ("--enable-new-dtags", "RUNPATH"),
        ("--disable-new-dtags", "RPATH"),
    ] {
        run(linker(&d).args([
            "--incremental-state",
            "state",
            flag,
            "-rpath",
            "$ORIGIN/empty",
            "--rpath=$ORIGIN/lib",
            "main.o",
            "lib/libmitts_path.so",
        ]));
        let dynamic = Command::new("readelf")
            .current_dir(&d)
            .args(["-d", "out"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&dynamic.stdout)
            .lines()
            .any(|line| line.contains(tag) && line.contains("$ORIGIN/empty:$ORIGIN/lib")));
        assert_eq!(
            Command::new(d.join("out"))
                .env_remove("LD_LIBRARY_PATH")
                .status()
                .unwrap()
                .code(),
            Some(42)
        );
    }
    run(linker(&d).args([
        "--incremental-state",
        "state",
        "-rpath=/different",
        "main.o",
        "lib/libmitts_path.so",
    ]));
    let tags = Command::new("readelf")
        .current_dir(&d)
        .args(["-d", "out"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&tags.stdout).contains("[/different]"));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn missing_section_stays_undefined() {
    let d = fixture("missing");
    assemble(
        &d,
        "start",
        ".text\n.global _start\n_start: lea __start_missing(%rip),%rax; ret\n",
    );
    let output = linker(&d).arg("start.o").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("__start_missing"));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn weak_boundary_and_shared_library_reference() {
    let d = fixture("weak");
    assemble(&d,"main",".weak __start_items\n.text\n.global _start\n_start: mov __start_items@GOTPCREL(%rip),%rax; test %rax,%rax; jz absent; mov (%rax),%edi; jmp done\nabsent: xor %edi,%edi\ndone: mov $60,%eax; syscall\n");
    assemble(&d, "item", ".section items,\"aw\"\n.long 42\n");
    run(linker(&d).args(["main.o", "item.o"]));
    assert_eq!(
        Command::new(d.join("out")).status().unwrap().code(),
        Some(42)
    );
    run(linker(&d).arg("main.o"));
    assert_eq!(
        Command::new(d.join("out")).status().unwrap().code(),
        Some(0)
    );
    assemble(&d,"reader",".text\n.global value\n.type value,@function\nvalue: mov __start_items@GOTPCREL(%rip),%rax; mov (%rax),%eax; ret\n");
    run(Command::new("cc").current_dir(&d).args([
        "-nostdlib",
        "-shared",
        "-Wl,-soname,libreader.so",
        "-o",
        "libreader.so",
        "reader.o",
    ]));
    assemble(
        &d,
        "call",
        ".text\n.global _start\n_start: call value@PLT; mov %eax,%edi; mov $60,%eax; syscall\n",
    );
    run(linker(&d).args(["-rpath", "$ORIGIN", "call.o", "item.o", "libreader.so"]));
    assert_eq!(
        Command::new(d.join("out"))
            .env_remove("LD_LIBRARY_PATH")
            .status()
            .unwrap()
            .code(),
        Some(42)
    );
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn discarded_boundary_reference_does_not_keep_other_contributions() {
    let d = fixture("dead");
    assemble(&d,"entry",".text\n.global _start\n_start: mov item(%rip),%edi; mov $60,%eax; syscall\n.section entries,\"a\"\nitem: .long 42\n.section .text.dead,\"ax\"\nlea __start_entries(%rip),%rax\n");
    for flags in ["a", "aw"] {
        assemble(
            &d,
            "unused",
            &format!(".section entries,\"{flags}\"\n.quad unresolved\n"),
        );
        run(linker(&d).args(["entry.o", "unused.o"]));
        assert_eq!(
            Command::new(d.join("out")).status().unwrap().code(),
            Some(42)
        );
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn section_bounds() {
    let d = fixture("bounds");
    assemble(&d,"main",".text\n.global _start\n_start: lea __start_linkme_TESTS(%rip),%rax; lea __stop_linkme_TESTS(%rip),%rdx; sub %rax,%rdx; cmp $16,%rdx; jne fail; mov (%rax),%edi; add 8(%rax),%edi; jmp done\nfail: mov $1,%edi\ndone: mov $60,%eax; syscall\n");
    for (name, n) in [("one", 19), ("two", 23)] {
        assemble(&d,name,&format!(".section linkme_TESTS,\"aw\"\n.balign 8\n.quad {n}\n.section other,\"awR\"\n.quad 99\n"));
    }
    run(linker(&d).args(["main.o", "one.o", "two.o"]));
    assert_eq!(
        Command::new(d.join("out")).status().unwrap().code(),
        Some(42)
    );
    fs::remove_dir_all(d).unwrap();
}

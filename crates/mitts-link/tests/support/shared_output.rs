/*
 * Mitts Link — Differential ELF shared-library tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{ok, Temp};

#[test]
fn loads_a_shared_library_with_anonymous_exports_and_runtime_bindings() {
    let dir = Temp::new();
    let object = compile(
        &dir,
        "numbers",
        r#"
        extern int from_main(void);
        static int state;
        static __thread int hidden_tls __attribute__((tls_model("initial-exec"))) = 4;
        __thread int public_tls __attribute__((tls_model("initial-exec"))) = 2;
        __attribute__((constructor)) static void initialize(void) { state = 6; }
        int hook(void) { return 3; }
        int helper(void) { return 9; }
        int answer(void) {
            extern int protected_hook(void);
            return hook() + helper() + from_main() + state + hidden_tls + public_tls + protected_hook();
        }
        "#,
    );
    let protected = compile(&dir, "protected", "int protected_hook(void) { return 11; }");
    let protected_reference = dir.assemble(
        "protected_reference",
        ".protected protected_hook\n.text\nlocal: jmp protected_hook@PLT\n\
         .section .note.GNU-stack,\"\",@progbits\n",
    );
    let metadata = dir.assemble(
        "metadata",
        r#"
        .section .rustc,"G",@progbits,metadata_group,comdat
        .globl rust_metadata_numbers
        .type rust_metadata_numbers,@object
        rust_metadata_numbers: .ascii "opaque metadata"
        .size rust_metadata_numbers, .-rust_metadata_numbers
        .section .debug_info,"",@progbits
        .zero 524288
        .section .note.GNU-stack,"",@progbits
        "#,
    );
    let flags = [
        "-shared",
        "--gc-sections",
        "--hash-style=sysv",
        "-z",
        "now",
        "--soname=libnumbers.so.1",
        "--version-script=exports.map",
        "--no-undefined-version",
    ];
    fs::write(
        dir.0.join("exports.map"),
        "{ global: answer/* comment */; hook; protected_hook; public_tls; rust_metadata_numbers; local: *; };",
    )
    .unwrap();
    let inputs = [object, protected, protected_reference, metadata];
    ok(dir.link(&inputs).current_dir(&dir.0).args(flags));
    ok(Command::new("ld")
        .current_dir(&dir.0)
        .args(flags)
        .args(["-o", "reference.so"])
        .args(&inputs));

    let loader = compile(
        &dir,
        "loader",
        r#"
        #include <dlfcn.h>
        #include <stdio.h>
        int hook(void) { return 7; }
        int helper(void) { return 100; }
        int from_main(void) { return 20; }
        int protected_hook(void) { return 200; }
        int main(int argc, char **argv) {
            void *library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
            if (!library) { fprintf(stderr, "%s\n", dlerror()); return 1; }
            int (*answer)(void) = dlsym(library, "answer");
            int (*own_hook)(void) = dlsym(library, "hook");
            if (!answer || !own_hook || dlsym(library, "helper")) return 2;
            printf("%d %d\n", answer(), own_hook());
            return dlclose(library) != 0;
        }
        "#,
    );
    let consumer = dir.0.join("consume");
    ok(Command::new("cc")
        .args(["-rdynamic", "-o"])
        .arg(&consumer)
        .arg(loader)
        .arg("-ldl"));
    for file in ["reference.so", "a.out"] {
        let path = dir.0.join(file);
        let output = ok(Command::new(&consumer).arg(&path));
        assert_eq!(output.stdout, b"59 3\n");
        assert!(output.stderr.is_empty());
        let elf = readelf(&path);
        assert!(elf.contains("libnumbers.so.1"));
        assert!(elf.contains("STATIC_TLS") && elf.contains("R_X86_64_TPOFF64"));
        assert!(elf.contains(".eh_frame") && elf.contains(".tdata"));
        let section = elf
            .lines()
            .find(|line| {
                line.trim_start().starts_with('[')
                    && line.split_whitespace().any(|part| part == ".rustc")
            })
            .unwrap();
        let section = section
            .split_once(']')
            .unwrap()
            .0
            .trim_start()
            .trim_start_matches('[')
            .trim();
        let symbol = elf
            .lines()
            .find(|line| line.split_whitespace().last() == Some("rust_metadata_numbers"))
            .unwrap();
        assert_eq!(symbol.split_whitespace().nth(6), Some(section));
        assert!(!elf.contains(" INTERP ") && !elf.contains("Flags: PIE"));
        let dump = dir.0.join("metadata.dump");
        ok(Command::new("objcopy")
            .arg(format!("--dump-section=.rustc={}", dump.display()))
            .arg(&path)
            .arg(dir.0.join("copy.so")));
        assert_eq!(fs::read(&dump).unwrap(), b"opaque metadata");
    }
}

#[test]
fn strict_shared_options_reject_unresolved_bindings_and_exports() {
    let dir = Temp::new();
    let object = compile(
        &dir,
        "call",
        "extern int missing(void);\nint call(void) { return missing(); }\n",
    );
    let inputs = [object];
    let report = dir
        .link(&inputs)
        .args(["-shared", "-z", "defs"])
        .output()
        .unwrap();
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stderr).contains("undefined symbol missing"));
    fs::write(dir.0.join("exports.map"), "{global: nonexistent;local:*;};").unwrap();
    let report = dir
        .link(&inputs)
        .current_dir(&dir.0)
        .args([
            "-shared",
            "--no-undefined-version",
            "--version-script",
            "exports.map",
        ])
        .output()
        .unwrap();
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stderr)
        .contains("undefined version script symbol nonexistent"));
    assert!(!dir.0.join("a.out").exists());
}

#[test]
fn reuses_shared_layouts_for_code_and_metadata_edits() {
    let dir = Temp::new();
    let flags = [
        "--gc-sections",
        "--soname=libanswer.so.1",
        "--version-script=exports.map",
    ];
    let script = dir.0.join("exports.map");
    fs::write(&script, "{ global: answer; local: *; };").unwrap();
    let inputs = [edited_object(&dir, 123456789012, 20, "old")];
    assert!(!reused(&dir, &inputs, &flags));
    let original = fs::read(dir.0.join("a.out")).unwrap();

    edited_object(&dir, 123456789012, 21, "new");
    assert!(reused(&dir, &inputs, &flags));
    assert_ne!(fs::read(dir.0.join("a.out")).unwrap(), original);
    assert_fresh_bytes(&dir, &inputs, &flags);

    // A different private suffix and changed metadata need the semantic proof.
    edited_object(&dir, 923456789014, 22, "now");
    assert!(reused(&dir, &inputs, &flags));
    assert_fresh_bytes(&dir, &inputs, &flags);

    edited_object(&dir, 923456789014, 22, "larger");
    assert!(!reused(&dir, &inputs, &flags));
    assert_fresh_bytes(&dir, &inputs, &flags);

    fs::write(&script, "{ global: fallback; local: *; };").unwrap();
    assert!(!reused(&dir, &inputs, &flags));
    assert_fresh_bytes(&dir, &inputs, &flags);
    let other_soname = [
        "--gc-sections",
        "--soname=libanswer.so.2",
        "--version-script=exports.map",
    ];
    assert!(!reused(&dir, &inputs, &other_soname));
    assert_fresh_bytes(&dir, &inputs, &other_soname);
}

#[test]
fn a_script_name_is_literal_even_when_the_named_symbol_is_hidden() {
    let dir = Temp::new();
    let flags = [
        "--gc-sections",
        "--no-undefined-version",
        "--version-script=exports.map",
    ];
    fs::write(
        dir.0.join("exports.map"),
        "{ global: answer; helper.llvm.123456789012; local: *; };",
    )
    .unwrap();
    let inputs = [edited_object(&dir, 123456789012, 20, "old")];
    assert!(!reused(&dir, &inputs, &flags));
    let original = fs::read(dir.0.join("a.out")).unwrap();
    edited_object(&dir, 923456789014, 21, "new");
    let output = cached_link(&dir, &inputs, &flags).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("undefined version script symbol helper.llvm.123456789012"));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), original);
}

#[test]
fn small_archive_members_have_their_rust_metadata_tracked() {
    let dir = Temp::new();
    let start = dir.assemble("entry", ".globl exported\nexported: jmp answer@PLT\n");
    let member = edited_object(&dir, 123456789012, 20, "old");
    let archive = dir.archive("libanswer.a", "rcs", &[member]);
    assert!(fs::metadata(&archive).unwrap().len() < 64 * 1024);
    let inputs = [start, archive];
    assert!(!reused(&dir, &inputs, &[]));
    assert!(reused(&dir, &inputs, &[]));
    let original = fs::read(dir.0.join("a.out")).unwrap();
    let member = edited_object(&dir, 123456789012, 20, "new");
    dir.archive("libanswer.a", "rcs", &[member]);
    assert!(!reused(&dir, &inputs, &[]));
    assert_ne!(fs::read(dir.0.join("a.out")).unwrap(), original);
    assert_fresh_bytes(&dir, &inputs, &[]);
}

#[test]
fn a_metadata_relocation_cannot_hide_behind_the_shared_layout_proof() {
    let dir = Temp::new();
    let assemble = |target| {
        dir.assemble(
            "metadata_reloc",
            &format!(
                ".text\n.globl answer\nanswer: ret\n\
             .section .rustc,\"\",@progbits\n.quad 0\n\
             .section .other,\"\",@progbits\n.quad 0\n\
             .section {target},\"\",@progbits\n.reloc 0, R_X86_64_64, answer\n"
            ),
        )
    };
    let inputs = [assemble(".other")];
    assert!(!reused(&dir, &inputs, &[]));
    let original = fs::read(dir.0.join("a.out")).unwrap();
    assemble(".rustc");
    let output = cached_link(&dir, &inputs, &[]).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported .rustc metadata section"));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), original);
}

fn edited_object(dir: &Temp, suffix: u64, value: i32, metadata: &str) -> PathBuf {
    dir.assemble(
        "edited",
        &format!(
        ".section .text.answer,\"ax\",@progbits\n.globl answer\nanswer: jmp helper.llvm.{suffix}\n\
         .section .text.helper.llvm.{suffix},\"ax\",@progbits\n.hidden helper.llvm.{suffix}\n\
         .globl helper.llvm.{suffix}\nhelper.llvm.{suffix}: mov ${value},%eax\nret\n\
         .section .text.fallback,\"ax\",@progbits\n.globl fallback\nfallback: ret\n\
         .section .rustc,\"\",@progbits\n.ascii \"{metadata}\"\n"
    ),
    )
}

fn cached_link(dir: &Temp, inputs: &[PathBuf], flags: &[&str]) -> Command {
    let mut command = dir.link(inputs);
    command
        .current_dir(&dir.0)
        .env("MITTS_LINK_TRACE", "1")
        .args(["-shared", "--incremental-state", "layout"])
        .args(flags);
    command
}

fn reused(dir: &Temp, inputs: &[PathBuf], flags: &[&str]) -> bool {
    ok(&mut cached_link(dir, inputs, flags))
        .stdout
        .starts_with(b"mitts-link: reused incremental layout")
}

fn assert_fresh_bytes(dir: &Temp, inputs: &[PathBuf], flags: &[&str]) {
    ok(dir
        .link(inputs)
        .current_dir(&dir.0)
        .args(["-shared", "-o", "fresh.so"])
        .args(flags));
    assert_eq!(
        fs::read(dir.0.join("a.out")).unwrap(),
        fs::read(dir.0.join("fresh.so")).unwrap()
    );
}

fn compile(dir: &Temp, name: &str, source: &str) -> PathBuf {
    let path = dir.0.join(format!("{name}.c"));
    let object = dir.0.join(format!("{name}.o"));
    fs::write(&path, source).unwrap();
    ok(Command::new("cc")
        .args([
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-c",
            "-o",
        ])
        .arg(&object)
        .arg(path));
    object
}

fn readelf(path: &Path) -> String {
    let output = ok(Command::new("readelf")
        .args(["-W", "-l", "-d", "-S", "-r", "--dyn-syms"])
        .arg(path));
    String::from_utf8(output.stdout).unwrap()
}

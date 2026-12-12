/*
 * Mitts Link — CodeView references to the PE image base
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(target_os = "linux")]
use std::{fs, path::Path, process::Command};

#[test]
fn debug_symbol_can_reference_the_image_base() {
    let dir = std::env::temp_dir().join(format!("mitts-cv-image-base-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n movl $42, %eax\n ret\n.section .debug$T,\"dr\"\n.long 4\n.section .debug$S,\"dr\"\n.long 4\n.long 0xf1\n.long 20\n.short 18\n.short 0x110d\n.long 0x74\n.secrel32 __ImageBase\n.secidx __ImageBase\n.asciz \"base\"\n.byte 0\n").unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    let version = Command::new("rustc").arg("-vV").output().unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let lld = Path::new(std::str::from_utf8(&sysroot.stdout).unwrap().trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/rust-lld");
    for reference in [true, false] {
        let exe = dir.join(if reference {
            "reference.exe"
        } else {
            "mitts.exe"
        });
        let mut command = if reference {
            let mut command = Command::new(&lld);
            command.args(["-flavor", "link"]);
            command
        } else {
            let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
            command.arg("--coff-x64");
            command
        };
        let output = command
            .args([
                "/entry:mainCRTStartup",
                "/subsystem:console",
                "/nodefaultlib",
                "/debug",
                "/opt:ref",
            ])
            .arg(format!("/out:{}", exe.display()))
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "reference={reference}: {output:?}");
        let pdb = exe.with_extension("pdb");
        let output = Command::new("llvm-pdbutil")
            .arg("dump")
            .arg(if reference { "--globals" } else { "--symbols" })
            .arg(pdb)
            .output()
            .unwrap();
        assert!(output.status.success(), "reference={reference}: {output:?}");
        let image = fs::read(&exe).unwrap();
        let pe = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
        let sections = u16::from_le_bytes(image[pe + 6..pe + 8].try_into().unwrap());
        let expected = format!("addr = {:04}:0000", sections + 1);
        let dump = String::from_utf8_lossy(&output.stdout);
        assert!(
            dump.contains("`base`") && dump.contains(&expected),
            "reference={reference}, expected {expected}: {dump}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn debug_records_for_dead_sections_do_not_hide_live_symbols() {
    let dir = std::env::temp_dir().join(format!("mitts-cv-dead-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(
        &source,
        r#"
.text
.globl mainCRTStartup
mainCRTStartup: movl $42, %eax
ret
.section .text$dead,"xr",discard,dead_group
.globl dead_group
dead_group:
.Ldead: ret
.section .debug$T,"dr"
.long 4
.section .debug$S,"dr"
.long 4
.long 0xf1
.long 60
.short 18
.short 0x110d
.long 0x74
.secrel32 .Ldead
.secidx .Ldead
.asciz "dead"
.byte 0
.short 18
.short 0x110d
.long 0x74
.secrel32 mainCRTStartup
.secidx mainCRTStartup
.asciz "live"
.byte 0
.short 18
.short 0x110d
.long 0x74
.globl unresolved_debug_only
.secrel32 unresolved_debug_only
.secidx unresolved_debug_only
.asciz "lost"
.byte 0
"#,
    )
    .unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let exe = dir.join("mitts.exe");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "--coff-x64",
            "/entry:mainCRTStartup",
            "/nodefaultlib",
            "/debug",
            "/opt:ref",
        ])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let dump = Command::new("llvm-pdbutil")
        .args(["dump", "--symbols"])
        .arg(exe.with_extension("pdb"))
        .output()
        .unwrap();
    assert!(dump.status.success(), "{dump:?}");
    let text = String::from_utf8_lossy(&dump.stdout);
    assert!(text.contains("`live`"), "{text}");
    assert!(!text.contains("`dead`"), "{text}");
    assert!(!text.contains("`lost`"), "{text}");
    fs::write(
        &source,
        ".text\n.globl mainCRTStartup\nmainCRTStartup: call unresolved_debug_only\nret\n",
    )
    .unwrap();
    let compiled = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let failed = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "--coff-x64",
            "/entry:mainCRTStartup",
            "/nodefaultlib",
            "/debug",
            "/opt:ref",
        ])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!failed.status.success(), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("unresolved_debug_only"));
    fs::remove_dir_all(dir).unwrap();
}

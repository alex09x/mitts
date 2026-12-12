/*
 * Mitts Link — Windows default-library selection
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn nodefaultlib_suppresses_only_automatic_library_searches() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-nodefaultlib-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n xorl %eax, %eax\n ret\n.section .drectve,\"yn\"\n.ascii \" /DEFAULTLIB:Missing.LIB\"\n").unwrap();
    let compiled = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    for (flag, expected) in [
        (None, false),
        (Some("/NODEFAULTLIB"), true),
        (Some("/nodefaultlib:missing"), true),
        (Some("/nodefaultlib:other.lib"), false),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        cmd.arg("--coff-x64")
            .arg(format!("/out:{}", dir.join("test.exe").display()))
            .arg(&object);
        if let Some(flag) = flag {
            cmd.arg(flag);
        }
        let result = cmd.output().unwrap();
        assert_eq!(result.status.success(), expected, "{flag:?}: {result:?}");
    }
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/NODEFAULTLIB"])
        .arg(format!("/out:{}", dir.join("test.exe").display()))
        .arg(&object)
        .arg(dir.join("Missing.LIB"))
        .output()
        .unwrap();
    assert!(
        !result.status.success(),
        "explicit input must not be suppressed"
    );
    let directives = dir.join("directives.s");
    let directive_object = dir.join("directives.obj");
    fs::write(&directives, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .drectve,\"yn\"\n.ascii \" /DEFAULTLIB:Missing.LIB /DISALLOWLIB:missing.lib\"\n").unwrap();
    let compiled = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(directives)
        .arg("-o")
        .arg(&directive_object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/DEFAULTLIB:missing.lib"])
        .arg(format!("/out:{}", dir.join("test.exe").display()))
        .arg(directive_object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn archive_directive_excludes_a_previously_discovered_default_but_not_an_explicit_input() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-disallow-late-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let assemble = |name: &str, body: &str| {
        let source = dir.join(format!("{name}.s"));
        let object = dir.join(format!("{name}.obj"));
        fs::write(&source, body).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        object
    };
    let main = assemble("main", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n call use_a\n call use_b\n ret\n.section .drectve,\"yn\"\n.ascii \" /DEFAULTLIB:a.lib /DEFAULTLIB:b.lib\"\n");
    let a = assemble("a", ".text\n.globl use_a\nuse_a:\n ret\n.section .drectve,\"yn\"\n.ascii \" /DISALLOWLIB:b.lib\"\n");
    let b = assemble("b", ".text\n.globl use_b\nuse_b:\n ret\n");
    let a_lib = dir.join("a.lib");
    let b_lib = dir.join("b.lib");
    for (archive, object) in [(&a_lib, &a), (&b_lib, &b)] {
        let result = Command::new("llvm-ar")
            .arg("rcs")
            .arg(archive)
            .arg(object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    for explicit in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command
            .arg("--coff-x64")
            .arg(format!("/out:{}", dir.join("test.exe").display()))
            .arg(format!("/libpath:{}", dir.display()))
            .arg(&main);
        if explicit {
            command.arg(&b_lib);
        }
        let result = command.output().unwrap();
        assert_eq!(result.status.success(), explicit, "{result:?}");
        if !explicit {
            assert!(String::from_utf8_lossy(&result.stderr).contains("undefined COFF symbol use_b"));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/*
 * Mitts Link — COFF alternate symbol selection
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn weak_external_definition_in_archive_resolves_global_reference() {
    use std::{fs, path::Path, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-weak-archive-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let assemble = |name: &str, source: &str| {
        let input = dir.join(format!("{name}.s"));
        let output = dir.join(format!("{name}.obj"));
        fs::write(&input, source).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(input)
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        output
    };
    let entry = assemble("entry", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call weak_target\n addq $40, %rsp\n ret\n");
    let weak = assemble("weak", ".section .text$fallback,\"xr\",discard,fallback\n.globl fallback\nfallback:\n movl $42, %eax\n ret\n.weak weak_target\n.set weak_target, fallback\n");
    let strong = assemble(
        "strong",
        ".text\n.globl weak_target\nweak_target:\n movl $99, %eax\n ret\n",
    );
    let archive = dir.join("weak.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&archive)
        .arg(&weak)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let both = dir.join("both.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&both)
        .arg(&weak)
        .arg(&strong)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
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
        for (extra, archive, expected) in [
            (None, &archive, 42),
            (Some(&strong), &archive, 99),
            (None, &both, 42),
        ] {
            let exe = dir.join("test.exe");
            let mut command = if reference {
                let mut cmd = Command::new(&lld);
                cmd.args(["-flavor", "link"]);
                cmd
            } else {
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
                cmd.arg("--coff-x64");
                cmd
            };
            command
                .args([
                    "/entry:mainCRTStartup",
                    "/subsystem:console",
                    "/opt:ref",
                    "/nodefaultlib",
                ])
                .arg(format!("/out:{}", exe.display()))
                .arg(&entry);
            if let Some(extra) = extra {
                command.arg(extra);
            }
            let result = command.arg(archive).output().unwrap();
            assert!(result.status.success(), "reference={reference}: {result:?}");
            let result = Command::new("wine")
                .arg(exe)
                .env("WINEDEBUG", "-all")
                .output()
                .unwrap();
            assert_eq!(
                result.status.code(),
                Some(expected),
                "reference={reference}: {result:?}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn alternate_names_follow_archives_and_preserve_strong_definitions() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-alias-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let assemble = |name: &str, source: &str| {
        let input = dir.join(format!("{name}.s"));
        let output = dir.join(format!("{name}.obj"));
        fs::write(&input, source).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(input)
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        output
    };
    let entry = assemble("entry", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call weak\n addq $40, %rsp\n ret\n.section .drectve,\"yn\"\n.ascii \" /alternatename:weak=alternate\"\n");
    let alternate = assemble("alternate", ".section .text$alt,\"xr\",discard,alternate\n.globl alternate\nalternate:\n movl $42, %eax\n ret\n");
    let strong = assemble(
        "strong",
        ".text\n.globl weak\nweak:\n movl $99, %eax\n ret\n",
    );
    let library = dir.join("fallback.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&library)
        .arg(&alternate)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let both = dir.join("both.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&both)
        .arg(&alternate)
        .arg(&strong)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    for (extra, archive, expected) in [
        (None, &library, 42),
        (Some(&strong), &library, 99),
        (None, &both, 99),
    ] {
        let exe = dir.join("test.exe");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        cmd.args(["--coff-x64", "/opt:ref"])
            .arg(format!("/out:{}", exe.display()))
            .arg(&entry);
        if let Some(extra) = extra {
            cmd.arg(extra);
        }
        let result = cmd.arg(archive).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        let result = Command::new("wine")
            .arg(exe)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(expected), "{result:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn alternate_name_resolves_a_dll_import() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-alias-import-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call weak\n testl %eax, %eax\n setne %al\n movzbl %al, %eax\n addq $40, %rsp\n ret\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let definition = dir.join("kernel32.def");
    let library = dir.join("kernel32.lib");
    fs::write(
        &definition,
        "LIBRARY kernel32.dll\nEXPORTS\nGetCurrentProcessId\n",
    )
    .unwrap();
    let result = Command::new("llvm-dlltool")
        .args(["-m", "i386:x86-64", "-d"])
        .arg(definition)
        .arg("-l")
        .arg(&library)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "--coff-x64",
            "/opt:ref",
            "/alternatename:weak=GetCurrentProcessId",
        ])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .arg(library)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn weak_external_keeps_the_selected_comdat_definition() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-weak-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let assemble = |name: &str, source: &str| {
        let input = dir.join(format!("{name}.s"));
        let output = dir.join(format!("{name}.obj"));
        fs::write(&input, source).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(input)
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        output
    };
    let entry = assemble("entry", ".text\n.globl mainCRTStartup\n.weak weak\n.set weak, fallback\nmainCRTStartup:\n subq $40, %rsp\n call weak\n addq $40, %rsp\n ret\n");
    // LLVM's assembler resolves `.set` at assembly time. Point the relocation
    // at the weak external to exercise the COFF weak-alias record itself.
    let mut bytes = fs::read(&entry).unwrap();
    let symbols = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let weak = (0..count)
        .find(|index| {
            let at = symbols + index * 18;
            &bytes[at..at + 5] == b"weak\0" && bytes[at + 16] == 105
        })
        .unwrap();
    let relocs = u32::from_le_bytes(bytes[44..48].try_into().unwrap()) as usize;
    bytes[relocs + 4..relocs + 8].copy_from_slice(&(weak as u32).to_le_bytes());
    fs::write(&entry, bytes).unwrap();
    let fallback = assemble("fallback", ".section .text$fallback,\"xr\",discard,fallback\n.globl fallback\nfallback:\n movl $42, %eax\n ret\n");
    let strong = assemble(
        "strong",
        ".section .text$weak,\"xr\",discard,weak\n.globl weak\nweak:\n movl $99, %eax\n ret\n",
    );
    for (extra, expected) in [(None, 42), (Some(&strong), 99)] {
        let exe = dir.join("test.exe");
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command
            .args(["--coff-x64", "/opt:ref"])
            .arg(format!("/out:{}", exe.display()))
            .arg(&entry)
            .arg(&fallback);
        if let Some(extra) = extra {
            command.arg(extra);
        }
        let result = command.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        let result = Command::new("wine")
            .arg(exe)
            .env("WINEDEBUG", "-all")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(expected), "{result:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

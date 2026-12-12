/*
 * Mitts Link — Windows DLL loading test
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn loads_an_exported_dll_function() {
    use std::{fs, process::Command};

    let root = std::env::temp_dir().join(format!("mitts-pe-dll-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let assemble = |name: &str, source: &str| {
        let input = root.join(format!("{name}.s"));
        let output = root.join(format!("{name}.obj"));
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
    let dll_obj = assemble("dll", ".text\n.globl DllMain\nDllMain:\n movl $1, %eax\n ret\n.section .text$answer,\"xr\",discard,answer\n.globl answer\nanswer:\n movl $42, %eax\n ret\n.data\n.globl counter\ncounter:\n .long 3\n.section .drectve,\"yn\"\n.ascii \" /EXPORT:answer\"\n");
    let dll = root.join("sample.dll");
    let lib = root.join("import library with spaces.lib");
    let export_def = root.join("exports with spaces.def");
    fs::write(
        &export_def,
        "LIBRARY sample.dll\r\nEXPORTS\r\napi = answer\r\ncounter DATA\r\n",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/dll", "/entry:DllMain", "/opt:ref"])
        .arg(format!("/def:{}", export_def.display()))
        .arg(format!("/implib:{}", lib.display()))
        .arg(format!("/out:{}", dll.display()))
        .arg(&dll_obj)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(lib.is_file(), "missing generated import library");
    let main = assemble("main", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call answer\n movl %eax, 32(%rsp)\n call api\n addl 32(%rsp), %eax\n movq __imp_counter(%rip), %rcx\n addl (%rcx), %eax\n addq $40, %rsp\n ret\n");
    let exe = root.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&main)
        .arg(&lib)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(&exe)
        .current_dir(&root)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(87), "{result:?}");
    let sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    assert!(sysroot.status.success(), "{sysroot:?}");
    let sysroot = String::from_utf8(sysroot.stdout).unwrap();
    let version = Command::new("rustc").arg("-vV").output().unwrap();
    assert!(version.status.success(), "{version:?}");
    let version = String::from_utf8(version.stdout).unwrap();
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let lld = std::path::Path::new(sysroot.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/rust-lld");
    let lld_exe = root.join("lld-test.exe");
    let result = Command::new(lld)
        .args([
            "-flavor",
            "link",
            "/entry:mainCRTStartup",
            "/subsystem:console",
            "/nodefaultlib",
        ])
        .arg(format!("/out:{}", lld_exe.display()))
        .arg(&main)
        .arg(&lib)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(lld_exe)
        .current_dir(&root)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(87), "{result:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/dll", "/noentry", "/opt:ref"])
        .arg(format!("/def:{}", export_def.display()))
        .arg(format!("/out:{}", dll.display()))
        .arg(dll_obj)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(exe)
        .current_dir(&root)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(87), "{result:?}");
    fs::remove_dir_all(root).unwrap();
}

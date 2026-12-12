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
    let dll_obj = assemble("dll", ".text\n.globl DllMain\nDllMain:\n movl $1, %eax\n ret\n.section .text$answer,\"xr\",discard,answer\n.globl answer\nanswer:\n movl $42, %eax\n ret\n.section .drectve,\"yn\"\n.ascii \" /EXPORT:answer\"\n");
    let dll = root.join("sample.dll");
    let export_def = root.join("exports with spaces.def");
    fs::write(
        &export_def,
        "LIBRARY sample.dll\r\nEXPORTS\r\napi = answer\r\n",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/dll", "/entry:DllMain", "/opt:ref"])
        .arg(format!("/def:{}", export_def.display()))
        .arg(format!("/out:{}", dll.display()))
        .arg(&dll_obj)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let def = root.join("sample.def");
    let lib = root.join("sample.lib");
    fs::write(&def, "LIBRARY sample.dll\nEXPORTS\napi\nanswer\n").unwrap();
    let result = Command::new("llvm-dlltool")
        .args(["-m", "i386:x86-64", "-d"])
        .arg(def)
        .arg("-l")
        .arg(&lib)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let main = assemble("main", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call answer\n movl %eax, 32(%rsp)\n call api\n addl 32(%rsp), %eax\n addq $40, %rsp\n ret\n");
    let exe = root.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(main)
        .arg(lib)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(&exe)
        .current_dir(&root)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(84), "{result:?}");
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
    assert_eq!(result.status.code(), Some(84), "{result:?}");
    fs::remove_dir_all(root).unwrap();
}

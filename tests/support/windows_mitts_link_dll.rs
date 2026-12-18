/*
 * Mitts Build — native Windows DLL integration check
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::Path, process::Command};

pub(super) fn check(linker: &Path, root: &Path) {
    let dir = root.join("dll test");
    fs::create_dir(&dir).unwrap();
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
        super::success(result);
        output
    };
    let dll_obj = assemble("dll", ".text\n.globl answer\nanswer:\n movl $42, %eax\n ret\n.data\n.globl counter\ncounter:\n .long 3\n");
    let def = dir.join("exports.def");
    fs::write(&def, "LIBRARY sample.dll\nEXPORTS\nanswer\ncounter DATA\n").unwrap();
    let dll = dir.join("sample.dll");
    let lib = dir.join("sample.lib");
    let output = Command::new(linker)
        .args(["--coff-x64", "/dll", "/noentry", "/opt:ref"])
        .arg(format!("/def:{}", def.display()))
        .arg(format!("/out:{}", dll.display()))
        .arg(dll_obj)
        .output()
        .unwrap();
    super::success(output);
    assert!(lib.is_file());
    let sysroot = super::success(
        Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap(),
    );
    let sysroot = String::from_utf8(sysroot.stdout).unwrap();
    let host = super::success(Command::new("rustc").arg("-vV").output().unwrap());
    let host = String::from_utf8(host.stdout).unwrap();
    let host = host
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let lld = Path::new(sysroot.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/rust-lld.exe");
    // The program ends with ExitProcess, not a return from its entry point. A return ends
    // only the main thread: while the loader's worker threads are still alive (they idle
    // for about 30 s after loading sample.dll), the process waits for them and exits with
    // their code, 0. That made this check, for every linker, fail now and then.
    let kernel32_def = dir.join("kernel32.def");
    fs::write(
        &kernel32_def,
        "LIBRARY kernel32.dll\nEXPORTS\nExitProcess\n",
    )
    .unwrap();
    let kernel32 = dir.join("kernel32.lib");
    super::success(
        Command::new(&lld)
            .args(["-flavor", "link", "/lib", "/machine:x64"])
            .arg(format!("/def:{}", kernel32_def.display()))
            .arg(format!("/out:{}", kernel32.display()))
            .output()
            .unwrap(),
    );
    let main = assemble("main", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call answer\n movq __imp_counter(%rip), %rcx\n addl (%rcx), %eax\n movl %eax, %ecx\n call *__imp_ExitProcess(%rip)\n");
    let exe = dir.join("mitts-test.exe");
    let result = Command::new(linker)
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&main)
        .arg(&lib)
        .arg(&kernel32)
        .output()
        .unwrap();
    super::success(result);
    assert_eq!(
        Command::new(&exe)
            .current_dir(&dir)
            .status()
            .unwrap()
            .code(),
        Some(45)
    );
    let lld_exe = dir.join("lld-test.exe");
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
        .arg(&kernel32)
        .output()
        .unwrap();
    super::success(result);
    assert_eq!(
        Command::new(lld_exe)
            .current_dir(&dir)
            .status()
            .unwrap()
            .code(),
        Some(45)
    );
    let msvc_exe = dir.join("msvc-test.exe");
    let result = Command::new(msvc_linker())
        .args([
            "/entry:mainCRTStartup",
            "/subsystem:console",
            "/nodefaultlib",
        ])
        .arg(format!("/out:{}", msvc_exe.display()))
        .arg(&main)
        .arg(&lib)
        .arg(&kernel32)
        .output()
        .unwrap();
    super::success(result);
    assert_eq!(
        Command::new(msvc_exe)
            .current_dir(&dir)
            .status()
            .unwrap()
            .code(),
        Some(45)
    );
}

fn msvc_linker() -> std::path::PathBuf {
    let program_files =
        std::env::var_os("ProgramFiles(x86)").expect("Visual Studio installer path");
    let vswhere = Path::new(&program_files).join("Microsoft Visual Studio/Installer/vswhere.exe");
    let result = super::success(
        Command::new(vswhere)
            .args([
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-property",
                "installationPath",
            ])
            .output()
            .unwrap(),
    );
    let install = String::from_utf8(result.stdout).unwrap();
    let versions = Path::new(install.trim()).join("VC/Tools/MSVC");
    let mut candidates = fs::read_dir(versions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    candidates.sort();
    candidates
        .into_iter()
        .rev()
        .map(|path| path.join("bin/Hostx64/x64/link.exe"))
        .find(|path| path.is_file())
        .expect("MSVC linker")
}

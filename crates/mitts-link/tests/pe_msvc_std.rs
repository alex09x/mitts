/*
 * Mitts Build — Windows Rust standard library linker integration
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "requires Wine DLLs and the x86_64-pc-windows-msvc Rust target"]
fn links_and_runs_a_rust_standard_library_program() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-std-{}", std::process::id()));
    let libraries = temp.join("lib");
    let source = temp.join("src");
    fs::create_dir_all(&libraries).unwrap();
    fs::create_dir_all(&source).unwrap();
    for (library, dll) in [
        ("kernel32", "kernel32"),
        ("advapi32", "advapi32"),
        ("bcrypt", "bcrypt"),
        ("ntdll", "ntdll"),
        ("userenv", "userenv"),
        ("ws2_32", "ws2_32"),
        ("dbghelp", "dbghelp"),
        ("msvcrt", "msvcrt"),
        ("ucrt", "ucrtbase"),
        ("vcruntime", "vcruntime140"),
    ] {
        import_library(&libraries, library, dll);
    }
    let start = temp.join("startup.s");
    let start_object = temp.join("startup.obj");
    fs::write(
        &start,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n xorl %ecx, %ecx\n xorl %edx, %edx\n call main\n addq $40, %rsp\n ret\n.data\n.globl \"??_7type_info@@6B@\"\n\"??_7type_info@@6B@\":\n .quad 0\n",
    ).unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(start)
        .arg("-o")
        .arg(&start_object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let linker = temp.join("linker");
    fs::write(
        &linker,
        format!(
            "#!/bin/sh\nexec \"{}\" --coff-x64 \"$@\" \"/LIBPATH:{}\" \"{}\"\n",
            env!("CARGO_BIN_EXE_mitts-link"),
            libraries.display(),
            start_object.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.join("Cargo.toml"),
        "[package]\nname = \"pe-std-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[profile.release]\ndebug = false\n",
    ).unwrap();
    fs::write(
        source.join("main.rs"),
        r#"
        use std::cell::Cell;
        thread_local! { static VALUE: Cell<u32> = const { Cell::new(21) }; }
        fn main() {
            let value = std::thread::spawn(|| VALUE.with(|value| {
                value.set(value.get() * 2);
                value.get()
            })).join().unwrap();
            assert_eq!(VALUE.with(Cell::get), 21);
            println!("Windows Rust: {value}");
        }
    "#,
    )
    .unwrap();
    let output = Command::new("mitts")
        .current_dir(&temp)
        .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
        .env("RUSTFLAGS", "-C panic=abort -C link-arg=/DEBUG:NONE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let executable = temp.join("target/x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let output = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Windows Rust: 42"));
    let _ = fs::remove_dir_all(temp);
}

fn import_library(directory: &Path, library: &str, dll: &str) {
    let runtime = Path::new("/usr/lib/x86_64-linux-gnu/wine-development");
    let mut file = runtime.join(format!("{dll}.dll"));
    if !file.is_file() {
        file = runtime.join("fakedlls").join(format!("{dll}.dll"));
    }
    let output = Command::new("llvm-readobj")
        .arg("--coff-exports")
        .arg(file)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = String::from_utf8(output.stdout).unwrap();
    let mut def = format!("LIBRARY {dll}.dll\nEXPORTS\n");
    for line in output.lines() {
        if let Some(name) = line.trim().strip_prefix("Name: ") {
            if !name.is_empty() {
                def.push_str(name);
                def.push('\n');
            }
        }
    }
    let definition = directory.join(format!("{library}.def"));
    fs::write(&definition, def).unwrap();
    let output = Command::new("llvm-dlltool")
        .args(["-m", "i386:x86-64", "-d"])
        .arg(definition)
        .arg("-l")
        .arg(directory.join(format!("{library}.lib")))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

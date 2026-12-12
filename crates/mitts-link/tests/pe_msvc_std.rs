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
        .arg(&executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Windows Rust: 42"));
    // Exercise ring's nested env!/concat! link-name pattern in a dependency,
    // while the parent process carries another package's Cargo variables.
    let nested = temp.join("nested");
    fs::create_dir_all(nested.join("ringish/src")).unwrap();
    fs::create_dir_all(nested.join("src")).unwrap();
    fs::write(
        nested.join("ringish/Cargo.toml"),
        "[package]\nname='ringish'\nversion='0.17.14'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(nested.join("ringish/src/lib.rs"), r#"
        macro_rules! core_name_and_version { () => { concat!(env!("CARGO_PKG_NAME"), "_core_", env!("CARGO_PKG_VERSION_MAJOR"), "_", env!("CARGO_PKG_VERSION_MINOR"), "_", env!("CARGO_PKG_VERSION_PATCH"), "_", env!("CARGO_PKG_VERSION_PRE")) }; }
        macro_rules! prefix { () => { concat!(core_name_and_version!(), "_") }; }
        macro_rules! prefixed_item { ($name:ident) => { #[link_name = concat!(prefix!(), stringify!($name))] fn $name(a: u32) -> u32; }; }
        extern "C" { prefixed_item!(LIMB_is_zero); }
        pub fn call<T>(a: u32) -> u32 { let _ = std::marker::PhantomData::<T>; unsafe { LIMB_is_zero(a) } }
    "#).unwrap();
    fs::write(nested.join("Cargo.toml"), "[package]\nname='pe-std-fixture'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nringish={path='ringish'}\n[profile.release]\ndebug=false\n").unwrap();
    fs::write(nested.join("src/main.rs"), r#"
        #[no_mangle] pub extern "C" fn ringish_core_0_17_14__LIMB_is_zero(a: u32) -> u32 { u32::from(a == 0) }
        fn main() { println!("nested prefix: {}", ringish::call::<u8>(0)); }
    "#).unwrap();
    let output = Command::new("mitts")
        .current_dir(&nested)
        .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
        .env("CARGO_PKG_NAME", "mitts")
        .env("CARGO_PKG_VERSION", "0.5.21")
        .env("CARGO_PKG_VERSION_MAJOR", "0")
        .env("CARGO_PKG_VERSION_MINOR", "5")
        .env("CARGO_PKG_VERSION_PATCH", "21")
        .env("CARGO_PKG_VERSION_PRE", "")
        .env("RUSTFLAGS", "-C panic=abort -C link-arg=/DEBUG:NONE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let nested_exe = nested.join("target/x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let output = Command::new("wine")
        .arg(nested_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("nested prefix: 1"));
    let debug_target = temp.join("debug-target");
    let output = Command::new("mitts")
        .current_dir(&nested)
        .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .arg("--target-dir")
        .arg(&debug_target)
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
        .env("RUSTFLAGS", "-C panic=abort -C debuginfo=1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let debug_exe = debug_target.join("x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let output = Command::new("wine")
        .arg(&debug_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("nested prefix: 1"));
    let verify_pdb = |exe: &Path| {
        let debug_info = Command::new("llvm-readobj")
            .arg("--coff-debug-directory")
            .arg(exe)
            .output()
            .unwrap();
        assert!(debug_info.status.success(), "{debug_info:?}");
        let info = String::from_utf8_lossy(&debug_info.stdout);
        let pdb_name = info
            .lines()
            .find_map(|line| line.trim().strip_prefix("PDBFileName: "))
            .expect("PE debug directory has no PDB filename");
        let guid = info
            .lines()
            .find_map(|line| line.trim().strip_prefix("PDBGUID: "))
            .expect("PE debug directory has no PDB GUID")
            .to_owned();
        let pdb = exe.with_file_name(pdb_name);
        assert!(pdb.is_file(), "missing Rust debug PDB {pdb_name}");
        let info_file = temp.join("pdb-info.bin");
        let exported = Command::new("llvm-pdbutil")
            .args(["export", "--stream=1"])
            .arg(format!("--out={}", info_file.display()))
            .arg(&pdb)
            .output()
            .unwrap();
        assert!(exported.status.success(), "{exported:?}");
        let bytes = fs::read(info_file).unwrap();
        let pdb_guid = bytes[12..28]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(guid, format!("({pdb_guid})"), "PE and PDB GUID differ");
        let output = Command::new("llvm-pdbutil")
            .args(["dump", "--publics", "-l"])
            .arg(pdb)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let dump = String::from_utf8_lossy(&output.stdout);
        assert!(
            dump.contains("main.rs") && dump.contains("S_PUB32"),
            "{dump}"
        );
        guid
    };
    verify_pdb(&debug_exe);
    let warm_target = temp.join("warm-debug-target");
    let build_again = || {
        Command::new("mitts")
            .current_dir(&nested)
            .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
            .arg("--cache-dir")
            .arg(temp.join("cache"))
            .arg("--target-dir")
            .arg(&warm_target)
            .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
            .env("RUSTFLAGS", "-C panic=abort -C debuginfo=1")
            .output()
            .unwrap()
    };
    let output = build_again();
    assert!(output.status.success(), "{output:?}");
    let warm_exe = warm_target.join("x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let previous_guid = verify_pdb(&warm_exe);
    let main_file = nested.join("src/main.rs");
    let previous = fs::read_to_string(&main_file).unwrap();
    assert!(previous.contains("::<u8>(0)"));
    fs::write(&main_file, previous.replace("::<u8>(0)", "::<u8>(1)")).unwrap();
    let output = build_again();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .arg(&warm_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("nested prefix: 0"));
    assert_ne!(
        previous_guid,
        verify_pdb(&warm_exe),
        "changed executable retained a stale PDB GUID"
    );
    let threaded_target = temp.join("threaded-debug-target");
    let output = Command::new("mitts")
        .current_dir(&temp)
        .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .arg("--target-dir")
        .arg(&threaded_target)
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
        .env("RUSTFLAGS", "-C panic=abort -C debuginfo=1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let threaded_exe = threaded_target.join("x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let output = Command::new("wine")
        .arg(&threaded_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Windows Rust: 42"));
    verify_pdb(&threaded_exe);
    let full_target = temp.join("full-debug-target");
    let output = Command::new("mitts")
        .current_dir(&nested)
        .args(["build", "--release", "--target", "x86_64-pc-windows-msvc"])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .arg("--target-dir")
        .arg(&full_target)
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", &linker)
        .env("RUSTFLAGS", "-C panic=abort -C debuginfo=2")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let full_exe = full_target.join("x86_64-pc-windows-msvc/release/pe-std-fixture.exe");
    let output = Command::new("wine")
        .arg(&full_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("nested prefix: 0"));
    verify_pdb(&full_exe);
    let output = Command::new("llvm-readobj")
        .arg("--coff-debug-directory")
        .arg(&full_exe)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let info = String::from_utf8_lossy(&output.stdout);
    let pdb_name = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("PDBFileName: "))
        .unwrap();
    let output = Command::new("llvm-pdbutil")
        .args(["dump", "--types", "--ids"])
        .arg(full_exe.with_file_name(pdb_name))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let types = String::from_utf8_lossy(&output.stdout);
    assert!(
        types.contains("LF_STRUCTURE") && types.contains("LF_FIELDLIST"),
        "missing Rust structure types in full PDB"
    );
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

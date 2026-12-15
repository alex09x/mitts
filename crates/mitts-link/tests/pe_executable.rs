/*
 * Mitts Build — Windows PE executable tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;

#[test]
fn discarded_comdat_does_not_require_its_transitive_archive_symbols() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-dead-archive-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let entry = temp.join("entry.s");
    let helper = temp.join("helper.s");
    fs::write(&entry, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .text$dead,\"xr\",discard,dead\n.globl dead\ndead:\n call helper\n ret\n").unwrap();
    fs::write(&helper, ".section .text$helper,\"xr\",discard,helper\n.globl helper\nhelper:\n call unavailable\n ret\n").unwrap();
    let mut objects = Vec::new();
    for source in [&entry, &helper] {
        let object = source.with_extension("obj");
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        objects.push(object);
    }
    let archive = temp.join("helper.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&archive)
        .arg(&objects[1])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref"])
        .arg(format!("/out:{}", temp.join("test.exe").display()))
        .arg(&objects[0])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn undefined_symbol_names_its_referencing_function() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-undefined-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(
        &source,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n call missing_function\n ret\n",
    )
    .unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", temp.join("test.exe").display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("missing_function") && error.contains("mainCRTStartup"),
        "{error}"
    );
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn links_two_coff_objects_to_a_pe_executable() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-test-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let entry = temp.join("entry.s");
    let implementation = temp.join("answer.s");
    fs::write(
        &entry,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n call answer\n ret\n",
    )
    .unwrap();
    fs::write(
        &implementation,
        ".text\n.globl answer\nanswer:\n movl $42, %eax\n ret\n",
    )
    .unwrap();
    let mut objects = Vec::new();
    for source in [&entry, &implementation] {
        let object = source.with_extension("obj");
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        objects.push(object);
    }
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .args(&objects)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&executable).unwrap();
    assert_eq!(&bytes[..2], b"MZ");
    assert_eq!(&bytes[0x80..0x84], b"PE\0\0");
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    for header in bytes[0x188..].as_chunks::<40>().0.iter().take(sections) {
        let virtual_size = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let raw_size = u32::from_le_bytes(header[16..20].try_into().unwrap());
        assert!(virtual_size != 0 || raw_size != 0, "empty output section");
    }
    let runner = if cfg!(windows) { None } else { Some("wine") };
    let mut command = match runner {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(&executable);
            command
        }
        None => Command::new(&executable),
    };
    let result = command.env("WINEDEBUG", "-all").output().unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let gui = temp.join("gui.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args([
            "--coff-x64",
            "/subsystem:windows,5.2",
            "/DEBUG",
            "/NATVIS:fixture.natvis",
            "/DEBUG:NONE",
        ])
        .arg(format!("/out:{}", gui.display()))
        .args(&objects)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&gui).unwrap();
    assert_eq!(u16::from_le_bytes(bytes[0xdc..0xde].try_into().unwrap()), 2);
    assert_eq!(u16::from_le_bytes(bytes[0xc8..0xca].try_into().unwrap()), 5);
    assert_eq!(u16::from_le_bytes(bytes[0xca..0xcc].try_into().unwrap()), 2);
    let result = Command::new("wine")
        .arg(gui)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[test]
fn emits_a_loader_fixup_for_an_absolute_pointer() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-reloc-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n jmp *pointer(%rip)\nanswer:\n movl $42, %eax\n ret\n.data\n.p2align 3\npointer:\n .quad answer\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let image = fs::read(&executable).unwrap();
    let rva = u32::from_le_bytes(image[0x130..0x134].try_into().unwrap());
    let size = u32::from_le_bytes(image[0x134..0x138].try_into().unwrap());
    assert_ne!(rva, 0);
    assert!(size >= 12);
    let mut command = if cfg!(windows) {
        Command::new(&executable)
    } else {
        let mut command = Command::new("wine");
        command.arg(&executable);
        command
    };
    let result = command.env("WINEDEBUG", "-all").output().unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[cfg(target_os = "linux")]
#[test]
fn links_and_calls_a_windows_dll_from_an_import_library() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-import-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n subq $40, %rsp\n call GetCurrentProcessId\n testl %eax, %eax\n setne %al\n movzbl %al, %eax\n addq $40, %rsp\n ret\n.section .drectve,\"yn\"\n.ascii \" /DEFAULTLIB:kernel32.lib\"\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let definition = temp.join("kernel32.def");
    let library = temp.join("kernel32.lib");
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
    let executable = temp.join("test.exe");
    let response = temp.join("link args.rsp");
    fs::write(
        &response,
        format!(
            "/OUT:\"{}\" /LIBPATH:\"{}\" /NOLOGO \"{}\"",
            executable.display(),
            temp.display(),
            object.display()
        ),
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("@{}", response.display()))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[cfg(target_os = "linux")]
#[test]
fn links_a_rust_static_library() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-rlib-{}", std::process::id()));
    fs::create_dir_all(temp.join("src")).unwrap();
    let library_source = temp.join("src/lib.rs");
    let library = temp.join("target/x86_64-pc-windows-msvc/release/libanswer.rlib");
    fs::write(
        temp.join("Cargo.toml"),
        "[package]\nname = \"answer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        &library_source,
        "#![no_std]\n#[no_mangle]\npub extern \"C\" fn answer() -> i32 { 42 }\n",
    )
    .unwrap();
    let result = Command::new("mitts")
        .current_dir(&temp)
        .args([
            "build",
            "--release",
            "--lib",
            "--target",
            "x86_64-pc-windows-msvc",
        ])
        .arg("--cache-dir")
        .arg(temp.join("cache"))
        .env("RUSTFLAGS", "-C panic=abort")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(
        &source,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n call answer\n ret\n",
    )
    .unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .arg(object)
        .arg(library)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[cfg(target_os = "linux")]
#[test]
fn selects_the_first_matching_comdat_definition() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-comdat-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let mut objects = Vec::new();
    for (name, source) in [
        ("entry", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n call answer\n ret\n"),
        ("first", ".section .text$answer,\"xr\",discard,answer\n.globl answer\nanswer:\n movl $42, %eax\n ret\n"),
        ("second", ".section .text$answer,\"xr\",discard,answer\n.globl answer\nanswer:\n movl $99, %eax\n ret\n"),
    ] {
        let source_path = temp.join(format!("{name}.s"));
        let object = temp.join(format!("{name}.obj"));
        fs::write(&source_path, source).unwrap();
        let result = Command::new("clang")
            .args(["--target=x86_64-pc-windows-msvc", "-c"])
            .arg(source_path)
            .arg("-o")
            .arg(&object)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        objects.push(object);
    }
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .args(objects)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[cfg(target_os = "linux")]
#[test]
fn registers_amd64_unwind_records_with_the_windows_loader() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-unwind-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(
        &source,
        r#"
        .text
        .globl mainCRTStartup
    mainCRTStartup:
        subq $56, %rsp
        leaq target(%rip), %rcx
        leaq 32(%rsp), %rdx
        xorq %r8, %r8
        call RtlLookupFunctionEntry
        testq %rax, %rax
        setne %al
        movzbl %al, %eax
        addq $56, %rsp
        ret
        .globl target
        .seh_proc target
    target:
        pushq %rbp
        .seh_pushreg %rbp
        .seh_endprologue
        popq %rbp
        ret
        .seh_endproc
    "#,
    )
    .unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let definition = temp.join("ntdll.def");
    let library = temp.join("ntdll.lib");
    fs::write(
        &definition,
        "LIBRARY ntdll.dll\nEXPORTS\nRtlLookupFunctionEntry\n",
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
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .arg(object)
        .arg(library)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let image = fs::read(&executable).unwrap();
    assert_ne!(
        u32::from_le_bytes(image[0x120..0x124].try_into().unwrap()),
        0
    );
    let result = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

#[cfg(target_os = "linux")]
#[test]
fn initializes_thread_local_data_with_the_windows_loader() {
    let temp = std::env::temp_dir().join(format!("mitts-pe-tls-{}", std::process::id()));
    fs::create_dir_all(&temp).unwrap();
    let source = temp.join("entry.s");
    let object = temp.join("entry.obj");
    fs::write(
        &source,
        r#"
        .text
        .globl mainCRTStartup
    mainCRTStartup:
        movl _tls_index(%rip), %eax
        movq %gs:0x58, %rcx
        movq (%rcx,%rax,8), %rcx
        .byte 0x8b, 0x81
        .secrel32 tls_value
        ret
        .section .tls$ZZ,"dw"
        .p2align 2
    tls_value:
        .long 42
    "#,
    )
    .unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let executable = temp.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", executable.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let image = fs::read(&executable).unwrap();
    assert_ne!(
        u32::from_le_bytes(image[0x150..0x154].try_into().unwrap()),
        0
    );
    let result = Command::new("wine")
        .arg(executable)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let _ = fs::remove_dir_all(temp);
}

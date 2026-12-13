/*
 * Mitts Link — COFF section merge directives
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn preserves_user_named_sections_unless_explicitly_merged() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-named-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    let exe = dir.join("test.exe");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.data\n.byte 42\n.section .mydata,\"dw\"\n.byte 17\n.section .myread,\"dr\"\n.byte 23\n").unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let link = |extra: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
            .arg("--coff-x64")
            .args(extra)
            .arg(format!("/out:{}", exe.display()))
            .arg(&object)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let bytes = fs::read(&exe).unwrap();
        let count = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
        bytes[0x188..]
            .as_chunks::<40>()
            .0
            .iter()
            .take(count)
            .map(|header| header[..8].split(|b| *b == 0).next().unwrap().to_vec())
            .collect::<Vec<_>>()
    };
    let names = link(&[]);
    assert!(names.contains(&b".mydata".to_vec()), "{names:?}");
    assert!(names.contains(&b".myread".to_vec()), "{names:?}");
    let names = link(&["/merge:.mydata=.data"]);
    assert!(!names.contains(&b".mydata".to_vec()), "{names:?}");
    assert!(names.contains(&b".data".to_vec()), "{names:?}");
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .longsectA,\"dw\"\n.byte 1\n.section .longsectB,\"dw\"\n.byte 2\n").unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let names = link(&[]);
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_slice() == b".longsec")
            .count(),
        2,
        "{names:?}"
    );
    fs::write(&source, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .mixed$a,\"dr\"\n.byte 1\n.section .mixed$b,\"dw\"\n.byte 2\n").unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let names = link(&[]);
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_slice() == b".mixed")
            .count(),
        2,
        "{names:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn protects_function_pointer_table_on_its_own_page() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-fptable-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.s");
    let object = dir.join("input.obj");
    let exe = dir.join("test.exe");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.data\n.long 42\n.section .fptable,\"dw\"\n.space 256\n").unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let bytes = fs::read(&exe).unwrap();
    let count = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let headers = &bytes[0x188..];
    let find = |name: &[u8]| {
        headers
            .as_chunks::<40>()
            .0
            .iter()
            .take(count)
            .find(|h| h[..8].split(|b| *b == 0).next() == Some(name))
            .unwrap()
    };
    let data = find(b".data");
    let table = find(b".fptable");
    let data_rva = u32::from_le_bytes(data[12..16].try_into().unwrap());
    let table_rva = u32::from_le_bytes(table[12..16].try_into().unwrap());
    assert_ne!(data_rva / 4096, table_rva / 4096);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn accepts_equivalent_merges_and_rejects_incompatible_ones() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-merge-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n xorl %eax, %eax\n ret\n.section .rtc$AA,\"dr\"\n.ascii \"rtc-marker\"\n.section .drectve,\"yn\"\n.ascii \" /MERGE:.rtc=.rdata\"\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let rdata = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(sections)
        .find(|header| &header[..6] == b".rdata")
        .unwrap();
    let at = u32::from_le_bytes(rdata[20..24].try_into().unwrap()) as usize;
    let len = u32::from_le_bytes(rdata[8..12].try_into().unwrap()) as usize;
    assert!(bytes[at..at + len]
        .windows(10)
        .any(|window| window == b"rtc-marker"));
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.rtc=.text"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("conflicting COFF merges"));
    let input = dir.join("incompatible.s");
    let object = dir.join("incompatible.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .rtc$AA,\"dw\"\n.byte 1\n.section .drectve,\"yn\"\n.ascii \" /MERGE:.rtc=.rdata\"\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let rdata = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(sections)
        .find(|header| &header[..6] == b".rdata")
        .unwrap();
    assert_ne!(
        u32::from_le_bytes(rdata[36..40].try_into().unwrap()) & 0x80000000,
        0
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn merges_writable_data_into_executable_text_with_destination_flags() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-merge-text-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n movl value(%rip), %eax\n ret\n.data\n.globl value\nvalue:\n .long 42\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.data=.tmp", "/merge:.tmp=.text"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    let sections = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let headers = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(sections)
        .collect::<Vec<_>>();
    assert_eq!(
        headers
            .iter()
            .filter(|header| &header[..5] == b".text")
            .count(),
        1
    );
    assert!(headers.iter().all(|header| &header[..5] != b".data"));
    let text = headers
        .iter()
        .find(|header| &header[..5] == b".text")
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(text[36..40].try_into().unwrap()) & 0x80000000,
        0
    );
    let result = Command::new("wine")
        .arg(exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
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
    let reference = dir.join("reference.exe");
    let result = Command::new(lld)
        .args([
            "-flavor",
            "link",
            "/entry:mainCRTStartup",
            "/subsystem:console",
            "/nodefaultlib",
            "/merge:.data=.tmp",
            "/merge:.tmp=.text",
        ])
        .arg(format!("/out:{}", reference.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let reference_bytes = fs::read(&reference).unwrap();
    let pe = u32::from_le_bytes(reference_bytes[0x3c..0x40].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(reference_bytes[pe + 6..pe + 8].try_into().unwrap()) as usize;
    let optional =
        u16::from_le_bytes(reference_bytes[pe + 20..pe + 22].try_into().unwrap()) as usize;
    let target = reference_bytes[pe + 24 + optional..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(count)
        .find(|header| &header[..5] == b".text")
        .unwrap();
    assert_eq!(&target[36..40], &text[36..40]);
    let result = Command::new("wine")
        .arg(reference)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.a=.b", "/merge:.b=.a"])
        .arg(format!("/out:{}", dir.join("bad.exe").display()))
        .arg(dir.join("main.obj"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cyclic COFF /MERGE"));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn merge_renames_a_section_when_destination_is_absent() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-rename-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.s");
    let object = dir.join("main.obj");
    fs::write(&input, ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .source,\"dr\"\n.ascii \"custom-marker\"\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(input)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/merge:.source=.custom"])
        .arg(format!("/out:{}", exe.display()))
        .arg(object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(exe).unwrap();
    let count = u16::from_le_bytes(bytes[0x86..0x88].try_into().unwrap()) as usize;
    let header = bytes[0x188..]
        .as_chunks::<40>()
        .0
        .iter()
        .take(count)
        .find(|header| &header[..7] == b".custom")
        .unwrap();
    let at = u32::from_le_bytes(header[20..24].try_into().unwrap()) as usize;
    assert_eq!(&bytes[at..at + 13], b"custom-marker");
    fs::remove_dir_all(dir).unwrap();
}

/*
 * Mitts Link — PE resource integration tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn embeds_a_cvtres_resource_object() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-pe-resources-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.s");
    let object = dir.join("main.obj");
    let res = dir.join("resource.res");
    let resource = dir.join("resource.obj");
    let exe = dir.join("test.exe");
    fs::write(
        &source,
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n",
    )
    .unwrap();
    fs::write(&res, include_bytes!("fixtures/pe_resources/resource.res")).unwrap();
    fs::write(
        &resource,
        include_bytes!("fixtures/pe_resources/resource.obj"),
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
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .arg(&res)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let image = fs::read(&exe).unwrap();
    assert_ne!(
        u32::from_le_bytes(image[0x118..0x11c].try_into().unwrap()),
        0,
        "direct .res has no resource directory"
    );
    let output = Command::new("llvm-readobj")
        .arg("--coff-resources")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("Type: RCDATA"),
        "{output:?}"
    );
    let renamed = dir.join("resource.bin");
    fs::copy(&res, &renamed).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/dll", "/noentry"])
        .arg(format!("/out:{}", dir.join("resource-only.dll").display()))
        .arg(&renamed)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("llvm-readobj")
        .arg("--coff-resources")
        .arg(dir.join("resource-only.dll"))
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("Type: RCDATA"),
        "{output:?}"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .arg(&resource)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let image = fs::read(&exe).unwrap();
    assert_ne!(
        u32::from_le_bytes(image[0x118..0x11c].try_into().unwrap()),
        0,
        "missing resource directory RVA"
    );
    assert_ne!(
        u32::from_le_bytes(image[0x11c..0x120].try_into().unwrap()),
        0,
        "missing resource directory size"
    );
    let output = Command::new("llvm-readobj")
        .arg("--coff-resources")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Type: RCDATA")
            && text.contains("Name: (ID 1)")
            && text.contains("01000200 0300"),
        "{text}"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .arg(&resource)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let image = fs::read(&exe).unwrap();
    assert_ne!(
        u32::from_le_bytes(image[0x118..0x11c].try_into().unwrap()),
        0,
        "resource directory missing with /opt:ref"
    );
    let c_source = dir.join("lookup.c");
    let c_object = dir.join("lookup.obj");
    let import = dir.join("kernel32.lib");
    fs::write(
        &c_source,
        r#"
        __declspec(dllimport) void *FindResourceA(void *, const char *, const char *);
        __declspec(dllimport) void *LoadResource(void *, void *);
        __declspec(dllimport) void *LockResource(void *);
        __declspec(dllimport) unsigned long SizeofResource(void *, void *);
        int mainCRTStartup(void) {
            void *r = FindResourceA(0, (const char *)1, (const char *)10);
            if (!r || SizeofResource(0, r) != 6) return 1;
            void *h = LoadResource(0, r);
            const unsigned short *v = h ? LockResource(h) : 0;
            return v && v[0] == 1 && v[1] == 2 && v[2] == 3 ? 42 : 2;
        }
    "#,
    )
    .unwrap();
    fs::write(
        &import,
        include_bytes!("fixtures/pe_resources/kernel32.lib"),
    )
    .unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&c_source)
        .arg("-o")
        .arg(&c_object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&resource)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref", "/merge:.rsrc=.rdata"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&resource)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let res2 = dir.join("second.res");
    let resource2 = dir.join("second.obj");
    fs::write(&res2, include_bytes!("fixtures/pe_resources/second.res")).unwrap();
    fs::write(
        &resource2,
        include_bytes!("fixtures/pe_resources/second.obj"),
    )
    .unwrap();
    fs::write(&c_source, r#"
        __declspec(dllimport) void *FindResourceA(void *, const char *, const char *);
        __declspec(dllimport) void *LoadResource(void *, void *);
        __declspec(dllimport) void *LockResource(void *);
        __declspec(dllimport) unsigned long SizeofResource(void *, void *);
        int mainCRTStartup(void) {
            void *a = FindResourceA(0, (const char *)1, (const char *)10);
            void *b = FindResourceA(0, (const char *)2, (const char *)10);
            void *m = FindResourceA(0, (const char *)1, (const char *)24);
            void *named = FindResourceA(0, "MYNAME", (const char *)10);
            if (!a || !b || !m || !named || SizeofResource(0, a) != 6 || SizeofResource(0, b) != 6 || SizeofResource(0, named) != 6 || !SizeofResource(0, m)) return 1;
            void *h = LoadResource(0, b);
            const unsigned short *v = h ? LockResource(h) : 0;
            return v && v[0] == 4 && v[1] == 5 && v[2] == 6 ? 42 : 2;
        }
    "#).unwrap();
    let output = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-c"])
        .arg(&c_source)
        .arg("-o")
        .arg(&c_object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref", "/manifest:embed"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&resource)
        .arg(&resource2)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("llvm-readobj")
        .arg("--coff-resources")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Name: (ID 1)")
            && text.contains("Name: (ID 2)")
            && text.contains("MYNAME")
            && text.contains("Type: MANIFEST"),
        "{text}"
    );
    let image = fs::read(&exe).unwrap();
    let resource_rva = u32::from_le_bytes(image[0x118..0x11c].try_into().unwrap());
    let resource_size = u32::from_le_bytes(image[0x11c..0x120].try_into().unwrap());
    let data_rvas: Vec<u32> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("DataRVA: 0x"))
        .map(|hex| u32::from_str_radix(hex, 16).unwrap())
        .collect();
    assert_eq!(data_rvas.len(), 4, "{text}");
    assert!(
        data_rvas
            .iter()
            .all(|rva| *rva >= resource_rva && *rva < resource_rva + resource_size),
        "resource payload is outside the resource section: {data_rvas:?}"
    );
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref", "/manifest:embed"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&res)
        .arg(&res2)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref", "/manifest:embed"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&res)
        .arg(&resource2)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let pdb = dir.join("test.pdb");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/opt:ref", "/manifest:embed", "/debug"])
        .arg(format!("/pdb:{}", pdb.display()))
        .arg(format!("/out:{}", exe.display()))
        .arg(&c_object)
        .arg(&res)
        .arg(&resource2)
        .arg(&import)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("llvm-pdbutil")
        .args(["dump", "--summary"])
        .arg(&pdb)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("wine")
        .env("WINEDEBUG", "-all")
        .arg(&exe)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .arg(&resource)
        .arg(&resource)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("duplicate PE resource entry"),
        "{output:?}"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .arg(&res)
        .arg(&res)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("duplicate PE resource entry"),
        "{output:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/*
 * Mitts Link — COFF /INCLUDE integration tests
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[test]
fn forced_symbols_pull_archives_and_survive_ref_gc() {
    use std::{fs, process::Command};

    let root = std::env::temp_dir().join(format!("mitts-pe-include-{}", std::process::id()));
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
    let entry = assemble("entry", ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n.section .drectve\n.ascii \" /include:kept\"\n");
    let entry_cli = assemble(
        "entry_cli",
        ".text\n.globl mainCRTStartup\nmainCRTStartup:\n ret\n",
    );
    let kept = assemble("kept", ".section .rdata$kept,\"dr\",discard,kept\n.globl kept\nkept:\n.ascii \"forced-unique-marker\"\n");
    let archive = root.join("libtest.lib");
    let result = Command::new("llvm-ar")
        .arg("rcs")
        .arg(&archive)
        .arg(kept)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    for (input, arg) in [(&entry, None), (&entry_cli, Some("/include:kept"))] {
        let exe = root.join("test.exe");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        cmd.arg("--coff-x64")
            .arg(format!("/out:{}", exe.display()))
            .arg("/opt:ref")
            .arg(input)
            .arg(&archive);
        if let Some(arg) = arg {
            cmd.arg(arg);
        }
        let result = cmd.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(fs::read(exe)
            .unwrap()
            .windows(b"forced-unique-marker".len())
            .any(|bytes| bytes == b"forced-unique-marker"));
    }
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .arg("--coff-x64")
        .arg(format!("/out:{}", root.join("bad.exe").display()))
        .arg("/include:missing")
        .arg(entry_cli)
        .arg(archive)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("unresolved COFF /INCLUDE symbol missing")
    );
    fs::remove_dir_all(root).unwrap();
}

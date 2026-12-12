/*
 * Mitts Link — CodeView input handling
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#[cfg(target_os = "linux")]
#[path = "../../../tests/support/windows_mitts_link_debug.rs"]
mod windows_mitts_link_debug;

#[cfg(target_os = "linux")]
#[test]
fn codeview_is_excluded_from_release_and_emitted_to_pdb_on_debug() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("mitts-cv-strip-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("unique_codeview_source.c");
    let object = dir.join("main.obj");
    fs::write(&source, "int mainCRTStartup(void) { return 42; }\n").unwrap();
    let result = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-g", "-gcodeview", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let exe = dir.join("test.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug:none", "/opt:ref"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(&exe).unwrap();
    assert!(!bytes
        .windows(b"unique_codeview_source.c".len())
        .any(|window| window == b"unique_codeview_source.c"));
    let result = Command::new("wine")
        .arg(&exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let debug_exe = dir.join("debug.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/out:{}", debug_exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let pdb = debug_exe.with_extension("pdb");
    assert!(pdb.is_file());
    windows_mitts_link_debug::check(&debug_exe);
    let result = Command::new("llvm-readobj")
        .arg("--coff-debug-directory")
        .arg(&debug_exe)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("debug.pdb"));
    let result = Command::new("llvm-pdbutil")
        .args(["dump", "--publics", "-l"])
        .arg(&pdb)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let dump = String::from_utf8_lossy(&result.stdout);
    assert!(
        dump.contains("mainCRTStartup") && dump.contains("unique_codeview_source.c"),
        "{dump}"
    );
    let result = Command::new("wine")
        .arg(&debug_exe)
        .env("WINEDEBUG", "-all")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(42), "{result:?}");
    let custom_pdb = dir.join("custom.pdb");
    let custom_exe = dir.join("custom.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug:full", "/pdbaltpath:%_PDB%"])
        .arg(format!("/pdb:{}", custom_pdb.display()))
        .arg(format!("/out:{}", custom_exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(custom_pdb.is_file());
    let result = Command::new("llvm-readobj")
        .arg("--coff-debug-directory")
        .arg(custom_exe)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("PDBFileName: custom.pdb"));
    let collision = dir.join("collision.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/pdb:{}", collision.display()))
        .arg(format!("/out:{}", collision.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!collision.exists());
    let natvis = dir.join("types.natvis");
    let content = b"<AutoVisualizer><Type Name=\"Item\"/></AutoVisualizer>\n";
    fs::write(&natvis, content).unwrap();
    let second_natvis = dir.join("other.natvis");
    let second_content = b"<AutoVisualizer><Type Name=\"Other\"/></AutoVisualizer>\n";
    fs::write(&second_natvis, second_content).unwrap();
    let natvis_exe = dir.join("natvis.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/natvis:{}", natvis.display()))
        .arg(format!("/natvis:{}", natvis.display()))
        .arg(format!("/natvis:{}", second_natvis.display()))
        .arg(format!("/out:{}", natvis_exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let normalized = natvis
        .to_str()
        .unwrap()
        .to_ascii_lowercase()
        .replace('/', "\\");
    let extracted = dir.join("extracted.natvis");
    let result = Command::new("llvm-pdbutil")
        .arg("export")
        .arg(format!("--stream=/src/files/{normalized}"))
        .arg(format!("--out={}", extracted.display()))
        .arg(natvis_exe.with_extension("pdb"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(extracted).unwrap(), content);
    let normalized = second_natvis
        .to_str()
        .unwrap()
        .to_ascii_lowercase()
        .replace('/', "\\");
    let extracted = dir.join("extracted-second.natvis");
    let result = Command::new("llvm-pdbutil")
        .arg("export")
        .arg(format!("--stream=/src/files/{normalized}"))
        .arg(format!("--out={}", extracted.display()))
        .arg(natvis_exe.with_extension("pdb"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(extracted).unwrap(), second_content);
    let result = Command::new("llvm-pdbutil")
        .args([
            "pretty",
            "--native",
            "--injected-sources",
            "--injected-source-content",
        ])
        .arg(natvis_exe.with_extension("pdb"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let visualizers = String::from_utf8_lossy(&result.stdout);
    assert!(
        visualizers.contains("Item") && visualizers.contains("Other"),
        "{visualizers}"
    );
    let missing_exe = dir.join("missing.exe");
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug", "/natvis:missing-file.natvis"])
        .arg(format!("/out:{}", missing_exe.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!missing_exe.exists());
    let blocked = dir.join("blocked.exe");
    let previous_pdb = dir.join("blocked.pdb");
    fs::create_dir(&blocked).unwrap();
    fs::write(&previous_pdb, b"old pdb contents").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/out:{}", blocked.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        fs::read(&previous_pdb).unwrap() == b"old pdb contents",
        "failed PE publication changed the old PDB"
    );
    fs::remove_file(&previous_pdb).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
        .args(["--coff-x64", "/debug"])
        .arg(format!("/out:{}", blocked.display()))
        .arg(&object)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        !previous_pdb.exists(),
        "failed PE publication left a new PDB"
    );
    fs::remove_dir_all(dir).unwrap();
}

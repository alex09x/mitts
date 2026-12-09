/*
 * Mitts Link — Mach-O dylib inputs loaded by dyld at run time
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::PathBuf, process::Command};

use super::{ok, Temp};

const MAIN: &str = r#"
    #include <stdio.h>
    extern int greet(int);
    extern int greet_base;
    int main(void) {
        if (greet(1) != 42 || greet_base != 41) return 1;
        return puts("dylib ok") < 0;
    }
"#;
const LIBRARY: &str = "int greet_base = 41; int greet(int x) { return greet_base + x; }";

/// One library is produced by Mitts Link (LC_DYLD_INFO_ONLY export trie) and
/// one by the Apple toolchain (LC_DYLD_EXPORTS_TRIE on current SDKs); each is
/// linked by direct path and by `-L`/`-l` search and then loaded through rpath.
#[test]
fn links_dylibs_by_path_and_search_and_loads_them_through_rpath() {
    let temp = Temp::new();
    temp.compile("main", MAIN);
    temp.compile("greet", LIBRARY);
    fs::create_dir(temp.0.join("mitts")).unwrap();
    fs::create_dir(temp.0.join("apple")).unwrap();
    ok(temp
        .linker()
        .args(["-dylib", "-o", "mitts/libgreet.dylib", "greet.o"]));
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-dynamiclib",
        "-install_name",
        "@rpath/libgreet.dylib",
        "-o",
        "apple/libgreet.dylib",
        "greet.o",
    ]));
    for dir in ["mitts", "apple"] {
        let rpath = format!("@executable_path/{dir}");
        let direct = format!("{dir}/libgreet.dylib");
        let search = format!("-L{dir}");
        for inputs in [vec![direct.as_str()], vec![search.as_str(), "-lgreet"]] {
            let _ = fs::remove_file(temp.0.join("app"));
            ok(temp
                .linker()
                .args(["-rpath", &rpath, "main.o"])
                .args(&inputs));
            let tools = ok(Command::new("otool").arg("-L").arg(temp.0.join("app")));
            assert!(
                String::from_utf8_lossy(&tools.stdout).contains("@rpath/libgreet.dylib"),
                "{dir} {inputs:?}"
            );
            assert_eq!(
                ok(&mut Command::new(temp.0.join("app"))).stdout,
                b"dylib ok\n",
                "{dir} {inputs:?}"
            );
        }
    }
    let missing = temp.linker().arg("main.o").output().unwrap();
    assert!(String::from_utf8_lossy(&missing.stderr).contains("undefined Mach-O symbol _greet"));
}

#[test]
fn links_exports_from_a_loader_relative_reexport() {
    let temp = Temp::new();
    temp.compile("main", MAIN);
    temp.compile("greet", LIBRARY);
    temp.compile("parent", "int parent(void) { return 0; }");
    fs::create_dir(temp.0.join("bundle")).unwrap();
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-dynamiclib",
        "greet.o",
        "-install_name",
        "@loader_path/libgreet.dylib",
        "-o",
        "bundle/libgreet.dylib",
    ]));
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-dynamiclib",
        "parent.o",
        "-Wl,-reexport_library,bundle/libgreet.dylib",
        "-install_name",
        "@loader_path/bundle/libparent.dylib",
        "-o",
        "bundle/libparent.dylib",
    ]));
    ok(temp.linker().args(["main.o", "bundle/libparent.dylib"]));
    assert_eq!(
        ok(&mut Command::new(temp.0.join("app"))).stdout,
        b"dylib ok\n"
    );
}

#[test]
fn load_commands_can_expand_the_header_before_text() {
    let temp = Temp::new();
    temp.compile("main", "int main(void) { return 0; }");
    let mut linker = temp.linker();
    for i in 0..128 {
        linker
            .arg("-rpath")
            .arg(format!("@loader_path/unused-directory-name-{i:04}"));
    }
    ok(linker.arg("main.o"));
    ok(&mut Command::new(temp.0.join("app")));
    let output = ok(Command::new("otool").args(["-l"]).arg(temp.0.join("app")));
    let commands = String::from_utf8(output.stdout).unwrap();
    assert_eq!(commands.matches("cmd LC_RPATH").count(), 128);
    let error = temp
        .linker()
        .args(["-rpath", "", "main.o"])
        .output()
        .unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("requires a nonempty path"));
}

#[test]
fn marks_weak_dylib_bindings_and_prefers_an_explicit_strong_provider() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int hook(void); int main(void) {return hook();}",
    );
    temp.compile("weak", "__attribute__((weak)) int hook(void) {return 17;}");
    temp.compile("strong", "int hook(void) {return 42;}");
    for name in ["weak", "strong"] {
        let library = format!("lib{name}.dylib");
        let install_name = format!("@loader_path/{library}");
        ok(Command::new("clang").current_dir(&temp.0).args([
            "-arch",
            "arm64",
            "-dynamiclib",
            &format!("{name}.o"),
            "-install_name",
            &install_name,
            "-o",
            &library,
        ]));
    }
    ok(temp.linker().args(["main.o", "libweak.dylib"]));
    let app = temp.0.join("app");
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(17));
    let header = ok(Command::new("otool").arg("-hv").arg(&app));
    assert!(String::from_utf8_lossy(&header.stdout).contains("BINDS_TO_WEAK"));
    ok(temp
        .linker()
        .args(["main.o", "libweak.dylib", "libstrong.dylib"]));
    assert_eq!(Command::new(&app).status().unwrap().code(), Some(42));
    ok(temp.linker().args([
        "-dylib",
        "-o",
        "liboverride.dylib",
        "libweak.dylib",
        "strong.o",
    ]));
    let header = ok(Command::new("otool")
        .current_dir(&temp.0)
        .args(["-hv", "liboverride.dylib"]));
    let flags = String::from_utf8_lossy(&header.stdout);
    assert!(
        flags.contains("WEAK_DEFINES") && flags.contains("BINDS_TO_WEAK"),
        "{flags}"
    );
}

#[test]
fn records_weak_bindings_for_local_exported_definitions() {
    let temp = Temp::new();
    temp.compile(
        "local",
        "__attribute__((weak)) int hook = 42; int *address_of_hook(void) {return &hook;}",
    );
    ok(temp
        .linker()
        .args(["-dylib", "-o", "liblocal.dylib", "local.o"]));
    let header = ok(Command::new("otool")
        .current_dir(&temp.0)
        .args(["-hv", "liblocal.dylib"]));
    let flags = String::from_utf8_lossy(&header.stdout);
    assert!(
        flags.contains("WEAK_DEFINES") && flags.contains("BINDS_TO_WEAK"),
        "{flags}"
    );
    fs::write(temp.0.join("exports"), "_address_of_hook\n").unwrap();
    ok(temp.linker().args([
        "-dylib",
        "-o",
        "libhidden.dylib",
        "local.o",
        "-exported_symbols_list",
        "exports",
    ]));
    let header = ok(Command::new("otool")
        .current_dir(&temp.0)
        .args(["-hv", "libhidden.dylib"]));
    let flags = String::from_utf8_lossy(&header.stdout);
    assert!(!flags.contains("BINDS_TO_WEAK"), "{flags}");
}

#[test]
fn an_executable_exports_a_strong_override_without_an_export_list() {
    let temp = Temp::new();
    temp.compile(
        "dep",
        "__attribute__((weak)) int hook = 17; int read_hook(void) {return hook;}",
    );
    temp.compile(
        "main",
        "int hook = 42; extern int read_hook(void); int main(void) {return read_hook() != 42;}",
    );
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-dynamiclib",
        "-Wl,-no_fixup_chains",
        "dep.o",
        "-install_name",
        "@loader_path/libdep.dylib",
        "-o",
        "libdep.dylib",
    ]));
    ok(temp
        .linker()
        .args(["-dead_strip", "main.o", "libdep.dylib"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn an_embedded_framework_option_finds_a_binary_only_framework() {
    let temp = Temp::new();
    temp.compile("greet", "int greet(void) { return 42; }");
    temp.compile(
        "main",
        r#"
        __asm__(".linker_option \"-framework\", \"Probe\"");
        extern int greet(void);
        int main(void) { return greet() != 42; }
        "#,
    );
    fs::create_dir(temp.0.join("Probe.framework")).unwrap();
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-dynamiclib",
        "greet.o",
        "-install_name",
        "@loader_path/Probe.framework/Probe",
        "-o",
        "Probe.framework/Probe",
    ]));
    ok(temp.linker().args(["-F.", "main.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn rejects_a_dylib_with_a_truncated_export_trie() {
    let temp = Temp::new();
    temp.compile("main", MAIN);
    temp.compile("greet", LIBRARY);
    ok(temp
        .linker()
        .args(["-dylib", "-o", "libgreet.dylib", "greet.o"]));
    let path = temp.0.join("libgreet.dylib");
    let mut bytes = fs::read(&path).unwrap();
    let len = bytes.len();
    // LC_DYLD_INFO_ONLY follows the segments; point its export trie past EOF.
    let commands = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
    let mut at = 32;
    for _ in 0..commands {
        let cmd = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if cmd == 0x8000_0022 {
            bytes[at + 40..at + 44].copy_from_slice(&(len as u32).to_le_bytes());
            bytes[at + 44..at + 48].copy_from_slice(&16u32.to_le_bytes());
        }
        at += size;
    }
    fs::write(&path, bytes).unwrap();
    let error = temp
        .linker()
        .args(["main.o", "libgreet.dylib"])
        .output()
        .unwrap();
    assert!(!error.status.success());
    assert!(
        String::from_utf8_lossy(&error.stderr).contains("export trie is outside the file"),
        "{}",
        String::from_utf8_lossy(&error.stderr)
    );
}

#[test]
fn a_dylib_with_an_explicitly_empty_export_trie_can_be_loaded() {
    let temp = Temp::new();
    temp.compile("main", "int main(void) { return 0; }");
    temp.compile("unexported", "int unexported(void) { return 1; }");
    fs::write(temp.0.join("empty"), b"").unwrap();
    ok(temp.linker().args([
        "-dylib",
        "-o",
        "libempty.dylib",
        "-exported_symbols_list",
        "empty",
        "unexported.o",
    ]));
    ok(temp
        .linker()
        .args(["-rpath", "@loader_path", "main.o", "libempty.dylib"]));
    ok(&mut Command::new(temp.0.join("app")));
}

/// The rustup `libstd-*.dylib` used by `-Cprefer-dynamic` is a real
/// `MH_DYLIB` input: an executable binding one of its exports must load it.
#[test]
fn binds_an_export_of_the_rustup_libstd_dylib() {
    let temp = Temp::new();
    let sysroot = ok(Command::new("rustc").args(["--print", "sysroot"]));
    let lib = PathBuf::from(String::from_utf8(sysroot.stdout).unwrap().trim())
        .join("lib/rustlib/aarch64-apple-darwin/lib");
    let libstd = fs::read_dir(&lib)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("libstd-") && name.ends_with(".dylib")
        })
        .expect("rustup libstd dylib");
    let symbols = ok(Command::new("nm").args(["-gU"]).arg(&libstd));
    let symbol = String::from_utf8(symbols.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(" T "))
        .map(|(_, name)| name.to_owned())
        // Legacy (`__ZN`) or v0 (`__R`) Rust mangling, depending on the toolchain.
        .find(|name| name.starts_with("__R") || name.starts_with("__ZN"))
        .expect("an exported libstd function");
    temp.compile(
        "main",
        &format!(
            "#include <stdio.h>\nextern char probe[] __asm__(\"{symbol}\");\nstatic char *volatile keep;\nint main(void) {{ keep = probe; return keep == 0 || puts(\"libstd ok\") < 0; }}\n"
        ),
    );
    let rpath = lib.to_str().unwrap();
    ok(temp.linker().args(["-rpath", rpath, "main.o"]).arg(&libstd));
    assert_eq!(
        ok(&mut Command::new(temp.0.join("app"))).stdout,
        b"libstd ok\n"
    );
}

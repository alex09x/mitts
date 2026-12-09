/*
 * Mitts Link — Native Apple Silicon Mach-O executable tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

#[path = "macho_executable/archive_and_dylib.rs"]
mod archive_and_dylib;
#[path = "macho_executable/dylib_inputs.rs"]
mod dylib_inputs;
#[path = "macho_executable/function_atoms.rs"]
mod function_atoms;
#[path = "macho_executable/runtime_symbols.rs"]
mod runtime_symbols;
#[path = "macho_executable/sparse_archive.rs"]
mod sparse_archive;
#[path = "macho_executable/unwind_personality.rs"]
mod unwind_personality;

use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "mitts-link-macho-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn compile(&self, name: &str, source: &str) {
        let file = format!("{name}.c");
        fs::write(self.0.join(&file), source).unwrap();
        ok(Command::new("clang").current_dir(&self.0).args([
            "-arch",
            "arm64",
            "-O1",
            "-fno-unwind-tables",
            "-fno-asynchronous-unwind-tables",
            "-c",
            &file,
        ]));
    }

    fn linker(&self) -> Command {
        let sdk = ok(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]));
        let sdk = String::from_utf8(sdk.stdout).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command.current_dir(&self.0).args([
            "--macho-arm64",
            "-arch",
            "arm64",
            "-syslibroot",
            sdk.trim(),
            "-lSystem",
            "-o",
            "app",
        ]);
        command
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ok(command: &mut Command) -> Output {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

#[test]
fn links_and_signs_an_arm64_executable_with_archive_and_dyld_references() {
    let temp = Temp::new();
    temp.compile(
        "main",
        r#"
        #include <stdio.h>
        extern int helper(int);
        static const char *volatile message = "native arm64";
        static _Thread_local volatile int zero;
        static _Thread_local volatile int initial = 41;
        int main(void) {
            if (zero || helper(initial) != 42) return 1;
            return puts(message) < 0;
        }
    "#,
    );
    temp.compile("helper", "int helper(int x) { return x + 1; }");
    ok(Command::new("ar")
        .current_dir(&temp.0)
        .args(["rcs", "libhelper.a", "helper.o"]));
    ok(temp.linker().args(["main.o", "libhelper.a"]));
    let app = temp.0.join("app");
    let first = fs::read(&app).unwrap();
    assert_eq!(&first[..8], b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01");
    ok(Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(&app));
    assert_eq!(ok(&mut Command::new(&app)).stdout, b"native arm64\n");
    ok(temp.linker().args(["main.o", "libhelper.a"]));
    assert_eq!(fs::read(&app).unwrap(), first);
}

#[test]
fn an_unresolved_import_leaves_the_previous_executable_alone() {
    let temp = Temp::new();
    temp.compile("missing", "extern int missing_mitts_test_symbol(void); int main(void) { return missing_mitts_test_symbol(); }");
    let app = temp.0.join("app");
    fs::write(&app, b"previous output").unwrap();
    let result = temp.linker().arg("missing.o").output().unwrap();
    assert!(!result.status.success());
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(
        diagnostic.contains("undefined Mach-O symbol _missing_mitts_test_symbol"),
        "{diagnostic}"
    );
    assert_eq!(fs::read(app).unwrap(), b"previous output");
}

#[test]
fn dead_strip_removes_an_unreachable_input_section() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("main.s"),
        r#"
        .text
        .globl _main
    _main:
        mov w0, #42
        ret
        .section __TEXT,__unused,regular,pure_instructions
    _unused:
        b _missing_in_dead_text
    "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "main.s"]));
    ok(temp.linker().args(["-dead_strip", "main.o"]));
    assert_eq!(
        Command::new(temp.0.join("app")).status().unwrap().code(),
        Some(42)
    );
}

#[test]
fn compact_unwind_handles_a_cxx_exception() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("unwind.cc"),
        r#"
        __attribute__((noinline)) void raise_error() { throw 42; }
        int main() {
            try { raise_error(); }
            catch (int value) { return value; }
            return 3;
        }
    "#,
    )
    .unwrap();
    ok(Command::new("clang++").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-O1",
        "-c",
        "unwind.cc",
    ]));
    ok(temp.linker().args(["unwind.o", "-lc++"]));
    let app = temp.0.join("app");
    assert_eq!(Command::new(app).status().unwrap().code(), Some(42));
}

#[test]
fn mitts_build_links_rust_threads_panics_and_a_proc_macro() {
    let temp = Temp::new();
    fs::create_dir(temp.0.join("src")).unwrap();
    fs::write(
        temp.0.join("Cargo.toml"),
        "[package]\nname = \"mach-native-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmach-probe-macros = { path = \"macros\" }\n",
    ).unwrap();
    fs::write(
        temp.0.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"mach-native-probe\"\nversion = \"0.1.0\"\ndependencies = [\"mach-probe-macros\"]\n\n[[package]]\nname = \"mach-probe-macros\"\nversion = \"0.1.0\"\n",
    ).unwrap();
    fs::create_dir_all(temp.0.join("macros/src")).unwrap();
    fs::write(
        temp.0.join("macros/Cargo.toml"),
        "[package]\nname = \"mach-probe-macros\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n",
    ).unwrap();
    fs::write(
        temp.0.join("macros/src/lib.rs"),
        r#"
        use proc_macro::TokenStream;
        #[proc_macro]
        pub fn add_one(input: TokenStream) -> TokenStream {
            format!("({input}) + 1").parse().unwrap()
        }
    "#,
    )
    .unwrap();
    fs::write(temp.0.join("src/main.rs"), r#"
        use std::cell::Cell;
        thread_local! { static VALUE: Cell<u32> = const { Cell::new(41) }; }
        #[inline(never)]
        fn probe_panic() { panic!("arm64 unwind"); }
        fn main() {
            std::panic::set_hook(Box::new(|_| {}));
            assert!(std::panic::catch_unwind(probe_panic).is_err());
            let child = std::thread::spawn(|| VALUE.with(|value| { value.set(mach_probe_macros::add_one!(value.get())); value.get() }));
            assert_eq!(VALUE.with(Cell::get), 41);
            println!("native Rust ARM64: {}", child.join().unwrap());
        }
    "#).unwrap();
    let tool = env!("CARGO_BIN_EXE_mitts-link").replace('\'', "'\\''");
    let wrapper = temp.0.join("ld");
    let log = temp.0.join("dylib-links");
    let quoted_log = log.to_str().unwrap().replace('\'', "'\\''");
    fs::write(&wrapper, format!(
        "#!/bin/sh\nfor arg; do if [ \"$arg\" = -dylib ]; then echo dylib >> '{quoted_log}'; break; fi; done\nexec '{tool}' --macho-arm64 \"$@\"\n"
    )).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let mut flags = OsString::from("-Clinker=clang\x1f-Clink-arg=-fuse-ld=");
    flags.push(wrapper);
    let mitts = std::env::var_os("MITTS_CI_BIN").unwrap_or_else(|| "mitts".into());
    ok(Command::new(mitts)
        .current_dir(&temp.0)
        .env("MITTS_CACHE_DIR", temp.0.join("cache"))
        .env_remove("RUSTFLAGS")
        .env("CARGO_ENCODED_RUSTFLAGS", flags)
        .args(["build", "--release", "--locked", "--target-dir", "target"]));
    assert_eq!(fs::read(log).unwrap(), b"dylib\n");
    let app = temp.0.join("target/release/mach-native-probe");
    assert_eq!(
        ok(&mut Command::new(&app)).stdout,
        b"native Rust ARM64: 42\n"
    );
    let info = ok(Command::new("codesign").args(["-dv"]).arg(app));
    assert!(String::from_utf8_lossy(&info.stderr).contains("Identifier=org.mitts.link."));
}

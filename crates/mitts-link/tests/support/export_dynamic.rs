/*
 * Mitts Link — `-export-dynamic` for executables (`g++ -rdynamic`)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::startup_crt::compiler_file;
use super::{interpreter, ok, readelf, Temp};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// An executable that `dlopen`s a plugin which calls back into the executable: the
/// callback must be in the executable's dynamic symbol table, which `-export-dynamic` (from
/// `g++ -rdynamic`) puts it in. Without the option the plugin cannot load.
#[test]
fn a_plugin_loaded_with_dlopen_binds_to_the_executables_definitions() {
    let Some(libc) = compiler_file("libc.so.6") else {
        eprintln!("export-dynamic test requires glibc");
        return;
    };
    let dir = Temp::new();
    let plugin_source = dir.0.join("plugin.c");
    fs::write(
        &plugin_source,
        "int host_value(void);\nint plugin_value(void) { return host_value() + 1; }\n",
    )
    .unwrap();
    ok(Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(dir.0.join("plugin.so"))
        .arg(&plugin_source));
    let main_source = dir.0.join("main.c");
    fs::write(
        &main_source,
        r#"
        #include <dlfcn.h>
        #include <stdio.h>
        int host_value(void) { return 41; }
        __attribute__((visibility("hidden"))) int host_private(void) { return 7; }
        int main(int argc, char **argv) {
            void *plugin = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
            if (!plugin) { fprintf(stderr, "%s\n", dlerror()); return 3; }
            int (*value)(void) = dlsym(plugin, "plugin_value");
            if (!value) return 4;
            printf("%d %d\n", value(), host_private());
            return dlclose(plugin) != 0;
        }
        "#,
    )
    .unwrap();
    let main = dir.0.join("main.o");
    // `-fPIC`: `stderr` from libc through the GOT (Mitts Link makes no copy relocations).
    ok(Command::new("cc")
        .args(["-c", "-O1", "-fPIC", "-o"])
        .arg(&main)
        .arg(&main_source));
    let inputs: Vec<PathBuf> = vec![
        compiler_file("Scrt1.o").expect("glibc startup object"),
        compiler_file("crti.o").expect("CRT prologue"),
        compiler_file("crtbeginS.o").expect("compiler startup object"),
        main,
        libc,
        compiler_file("crtendS.o").expect("compiler finalization object"),
        compiler_file("crtn.o").expect("CRT epilogue"),
    ];
    let loader = interpreter();
    let plugin = dir.0.join("plugin.so");
    let run = |executable: &PathBuf| Command::new(executable).arg(&plugin).output().unwrap();

    // Without the option the executable exports nothing the plugin needs.
    ok(dir
        .link(&inputs)
        .args(["-pie", "--dynamic-linker", &loader]));
    let plain = run(&dir.0.join("a.out"));
    assert_eq!(plain.status.code(), Some(3), "{plain:?}");
    assert!(String::from_utf8_lossy(&plain.stderr).contains("host_value"));

    let reference = dir.0.join("reference");
    ok(Command::new("ld")
        .args(["-pie", "--dynamic-linker", &loader, "-export-dynamic", "-o"])
        .arg(&reference)
        .args(&inputs));
    let expected = ok(Command::new(&reference).arg(&plugin));
    assert_eq!(expected.stdout, b"42 7\n");

    // Both spellings GNU ld takes, and `-E`.
    for flag in ["-export-dynamic", "--export-dynamic", "-E"] {
        ok(dir
            .link(&inputs)
            .args(["-pie", "--dynamic-linker", &loader, flag]));
        let executable = dir.0.join("a.out");
        let actual = run(&executable);
        assert!(actual.status.success(), "{flag}: {actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{flag}");
        let symbols = readelf(&["-W", "--dyn-syms"], &executable);
        let exported = |name: &str| {
            symbols
                .lines()
                .any(|line| line.split_whitespace().last() == Some(name))
        };
        assert!(exported("host_value"), "{flag}:\n{symbols}");
        assert!(exported("main"), "{flag}:\n{symbols}");
        assert!(!exported("host_private"), "hidden stays local:\n{symbols}");
    }

    // The last of the two options wins, as in GNU ld.
    ok(dir.link(&inputs).args([
        "-pie",
        "--dynamic-linker",
        &loader,
        "--export-dynamic",
        "--no-export-dynamic",
    ]));
    assert_eq!(run(&dir.0.join("a.out")).status.code(), Some(3));
}

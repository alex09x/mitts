/*
 * Mitts Link — Mach-O archive roots and data-only dylib acceptance
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, process::Command};

use super::{ok, Temp};

#[test]
fn extracts_the_entry_and_dependencies_from_an_indexed_archive() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int first(void); int main(void) {return first() != 42;}",
    );
    temp.compile(
        "first",
        "extern int second(void); int first(void) {return second() + 1;}",
    );
    temp.compile("second", "int second(void) {return 41;}");
    ok(Command::new("ar").current_dir(&temp.0).args([
        "rcs",
        "libmain.a",
        "second.o",
        "first.o",
        "main.o",
    ]));
    let lib = temp.0.join("libmain.a");
    let mut archive = fs::read(&lib).unwrap();
    append_member(&mut archive, "unused/", b"junk");
    fs::write(lib, archive).unwrap();

    fs::create_dir(temp.0.join("-build")).unwrap();
    ok(temp.linker().args(["-o", "-build/app", "libmain.a"]));
    ok(&mut Command::new(temp.0.join("-build/app")));
}

fn append_member(archive: &mut Vec<u8>, name: &str, data: &[u8]) {
    let header = format!(
        "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
        0,
        0,
        0,
        644,
        data.len()
    );
    archive.extend_from_slice(header.as_bytes());
    archive.extend_from_slice(data);
    if !data.len().is_multiple_of(2) {
        archive.push(b'\n');
    }
}

#[test]
fn skips_non_objects_when_an_archive_has_no_index() {
    let temp = Temp::new();
    temp.compile("main", "int main(void) {return 0;}");
    let mut archive = b"!<arch>\n".to_vec();
    append_member(&mut archive, "readme/", b"notes");
    append_member(
        &mut archive,
        "main.o/",
        &fs::read(temp.0.join("main.o")).unwrap(),
    );
    fs::write(temp.0.join("libmain.a"), archive).unwrap();
    ok(temp.linker().arg("libmain.a"));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn diagnoses_an_archive_index_that_names_the_wrong_member() {
    let temp = Temp::new();
    temp.compile("other", "int other(void) {return 0;}");
    let mut archive = b"!<arch>\n".to_vec();
    let mut index = Vec::from(1u32.to_be_bytes());
    index.extend_from_slice(&82u32.to_be_bytes());
    index.extend_from_slice(b"_main\0");
    append_member(&mut archive, "/", &index);
    assert_eq!(archive.len(), 82);
    append_member(
        &mut archive,
        "other.o/",
        &fs::read(temp.0.join("other.o")).unwrap(),
    );
    fs::write(temp.0.join("libmain.a"), archive).unwrap();
    let output = temp.linker().arg("libmain.a").output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("other.o") && error.contains("stale Mach-O archive index for _main"),
        "{error}"
    );
}

#[test]
fn exports_data_from_an_archive_into_a_dylib_without_live_text() {
    let temp = Temp::new();
    temp.compile("data", "int answer = 42;");
    ok(Command::new("ar")
        .current_dir(&temp.0)
        .args(["rcs", "libdata.a", "data.o"]));
    fs::write(temp.0.join("exports"), "_answer\n").unwrap();
    ok(temp.linker().args([
        "-dylib",
        "-dead_strip",
        "-exported_symbols_list",
        "exports",
        "-o",
        "libanswer.dylib",
        "libdata.a",
    ]));
    fs::write(
        temp.0.join("probe.c"),
        r#"
        #include <dlfcn.h>
        int main(void) {
            void *lib = dlopen("./libanswer.dylib", RTLD_NOW | RTLD_LOCAL);
            if (!lib) return 1;
            int *answer = dlsym(lib, "answer");
            return !answer || *answer != 42;
        }
    "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["probe.c", "-o", "probe"]));
    ok(Command::new(temp.0.join("probe")).current_dir(&temp.0));

    fs::write(temp.0.join("exports"), "_absent\n").unwrap();
    let error = temp
        .linker()
        .args(["-dylib", "-exported_symbols_list", "exports", "libdata.a"])
        .output()
        .unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("missing Mach-O export _absent"));
}

#[test]
fn diagnoses_an_export_in_an_omitted_section() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("debug.s"),
        r#"
        .section __DWARF,__debug_mitts,regular,debug
        .globl _only_debug
    _only_debug:
        .long 42
    "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-c", "debug.s"]));
    fs::write(temp.0.join("exports"), "_only_debug\n").unwrap();
    let output = temp
        .linker()
        .args(["-dylib", "-exported_symbols_list", "exports", "debug.o"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot export Mach-O symbol _only_debug")
    );
}

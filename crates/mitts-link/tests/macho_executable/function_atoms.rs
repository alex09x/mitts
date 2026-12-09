/*
 * Mitts Link — Function-granular Mach-O dead stripping tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, process::Command};

use super::{ok, Temp};

fn symbols(temp: &Temp) -> String {
    String::from_utf8(ok(Command::new("nm").arg(temp.0.join("app"))).stdout).unwrap()
}

#[test]
fn dead_strip_drops_one_function_of_a_shared_text_section() {
    let temp = Temp::new();
    temp.compile(
        "atoms",
        r#"
        extern int missing_in_dead_function(void);
        static int hidden(int x) { return x * 2; }
        __attribute__((noinline)) int direct(int x) { return x + 1; }
        int dropped(void) { return missing_in_dead_function(); }
        __attribute__((used)) int retained(void) { return 7; }
        int (*volatile table[])(int) = { hidden };
        int main(void) { return direct(table[0](20)) + 1; }
    "#,
    );
    let object = ok(Command::new("otool")
        .args(["-lV", "atoms.o"])
        .current_dir(&temp.0));
    let header = String::from_utf8(object.stdout).unwrap();
    assert_eq!(header.matches("sectname __text").count(), 1, "{header}");
    ok(temp.linker().args(["-dead_strip", "atoms.o"]));
    assert_eq!(
        Command::new(temp.0.join("app")).status().unwrap().code(),
        Some(42)
    );
    let names = symbols(&temp);
    assert!(!names.contains("_dropped"), "{names}");
    for kept in ["_main", "_direct", "_retained", "_table"] {
        assert!(names.contains(kept), "{kept} missing:\n{names}");
    }
    // Without -dead_strip every function and its references stay linked.
    let result = temp.linker().arg("atoms.o").output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("_missing_in_dead_function"));
}

#[test]
fn dead_strip_keeps_exception_metadata_of_live_functions() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("unwind.cc"),
        r#"
        extern "C" int missing_in_dead_handler();
        __attribute__((noinline)) void raise_error() { throw 42; }
        int unused_handler() {
            try { return missing_in_dead_handler(); } catch (...) { return 1; }
        }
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
    ok(temp.linker().args(["-dead_strip", "unwind.o", "-lc++"]));
    assert_eq!(
        Command::new(temp.0.join("app")).status().unwrap().code(),
        Some(42)
    );
    assert!(!symbols(&temp).contains("unused_handler"));
}

#[test]
fn dead_unwind_record_does_not_require_its_personality() {
    let temp = Temp::new();
    temp.compile("main", "int main(void) { return 0; }");
    fs::write(
        temp.0.join("dead.s"),
        r#"
        .subsections_via_symbols
        .text
        .globl _dead
    _dead:
        mov w0, #1
        ret
        .section __LD,__compact_unwind,regular,debug
        .p2align 3
        .quad _dead
        .long 8
        .long 0x02000000
        .quad _missing_personality
        .quad 0
        "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "dead.s"]));
    ok(temp.linker().args(["-dead_strip", "main.o", "dead.o"]));
    ok(&mut Command::new(temp.0.join("app")));
    let error = temp.linker().args(["main.o", "dead.o"]).output().unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("_missing_personality"));
}

#[test]
fn dead_strip_keeps_a_function_range_named_by_another_object() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("function.s"),
        r#"
        .subsections_via_symbols
        .text
        .globl _main
    _main:
        mov w0, #0
        .globl _inside
    _inside:
        ret
        "#,
    )
    .unwrap();
    fs::write(
        temp.0.join("record.s"),
        r#"
        .section __LD,__compact_unwind,regular,debug
        .p2align 3
        .quad _main
        .long 8
        .long 0x02000000
        .quad 0
        .quad 0
        "#,
    )
    .unwrap();
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-c",
        "function.s",
        "record.s",
    ]));
    ok(temp
        .linker()
        .args(["-dead_strip", "function.o", "record.o"]));
    ok(&mut Command::new(temp.0.join("app")));
    assert!(symbols(&temp).contains("_inside"));
}

#[test]
fn dead_strip_preserves_alignment_inside_a_live_piece() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("align.s"),
        r#"
        .subsections_via_symbols
        .text
        .p2align 4
        .globl _unused
    _unused:
        ret
        .globl _main
    _main:
        adr x8, Laligned
        and x0, x8, #15
        ret
        .p2align 4
    Laligned:
        .long 0
        "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "align.s"]));
    ok(temp.linker().args(["-dead_strip", "align.o"]));
    ok(&mut Command::new(temp.0.join("app")));
    assert!(!symbols(&temp).contains("_unused"));
}

#[test]
fn dead_strip_preserves_a_pointer_with_a_cross_function_addend() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int (*volatile entry)(void); int main(void) { return entry() != 42; }",
    );
    fs::write(
        temp.0.join("pointer.s"),
        r#"
        .subsections_via_symbols
        .text
        .globl _head
        .weak_definition _head
    _head:
        ret
        .globl _tail
    _tail:
        mov w0, #42
        ret
        .data
        .p2align 3
        .globl _entry
    _entry:
        .quad _head + 4
        "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "pointer.s"]));
    ok(temp.linker().args(["-dead_strip", "main.o", "pointer.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn dead_strip_preserves_a_symbol_difference_with_a_cross_function_addend() {
    let temp = Temp::new();
    temp.compile(
        "main",
        r#"
        #include <stdint.h>
        extern char anchor;
        extern intptr_t delta;
        int main(void) {
            uintptr_t address = (uintptr_t)&anchor + delta;
            return ((int (*)(void))address)() != 42;
        }
        "#,
    );
    fs::write(
        temp.0.join("delta.s"),
        r#"
        .subsections_via_symbols
        .text
        .globl _head
    _head:
        ret
        .globl _tail
    _tail:
        mov w0, #42
        ret
        .data
        .globl _anchor
    _anchor:
        .byte 0
        .p2align 3
        .globl _delta
    _delta:
        .quad _head + 4 - _anchor
        "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "delta.s"]));
    ok(temp.linker().args(["-dead_strip", "main.o", "delta.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

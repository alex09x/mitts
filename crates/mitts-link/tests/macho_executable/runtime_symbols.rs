/*
 * Mitts Link — Mach-O tentative definitions and image-local runtime symbols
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
fn allocates_a_common_at_its_largest_size_and_uses_regular_definitions() {
    let temp = Temp::new();
    temp.compile(
        "main",
        r#"
        #include <stdint.h>
        extern int shared[16];
        extern int overridden;
        extern int read_first(void);
        int main(void) {
            if ((uintptr_t)shared % 16384 != 0 || overridden != 42) return 1;
            for (int i = 0; i < 16; i++) if (shared[i]) return 2;
            shared[0] = 99;
            shared[15] = 123;
            return read_first() != 99 || shared[15] != 123;
        }
        "#,
    );
    for (name, code) in [
        (
            "small.c",
            concat!(
                "int shared[2] __attribute__((aligned(32768))); int overridden; ",
                "__attribute__((used)) int kept; int read_first(void) { return shared[0]; }",
            ),
        ),
        (
            "large.c",
            "int shared[16]; int overridden = 42; long long kept;",
        ),
    ] {
        fs::write(temp.0.join(name), code).unwrap();
        ok(Command::new("clang")
            .current_dir(&temp.0)
            .args(["-arch", "arm64", "-fcommon", "-c", name]));
    }
    ok(Command::new("ar")
        .current_dir(&temp.0)
        .args(["rcs", "libsmall.a", "small.o"]));
    ok(temp
        .linker()
        .args(["-dead_strip", "main.o", "large.o", "libsmall.a"]));
    ok(&mut Command::new(temp.0.join("app")));
    let symbols = ok(Command::new("nm").arg(temp.0.join("app")));
    assert!(String::from_utf8_lossy(&symbols.stdout).contains(" _kept"));
    let layout = ok(Command::new("otool").arg("-l").arg(temp.0.join("app")));
    assert!(String::from_utf8_lossy(&layout.stdout).contains("align 2^15"));
}

#[test]
fn rebases_the_image_handle_and_runs_cxx_static_destructors() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("main.cc"),
        r#"
        #include <cstdio>
        extern "C" const unsigned int __dso_handle;
        static const unsigned int *volatile image = &__dso_handle;
        struct Probe { ~Probe() { std::puts("static destructor"); } };
        Probe probe;
        int main() {
            if (*image != 0xfeedfacf) return 1;
            std::puts("main");
            return 0;
        }
        "#,
    )
    .unwrap();
    ok(Command::new("clang++").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-O1",
        "-fno-exceptions",
        "-fno-unwind-tables",
        "-fno-asynchronous-unwind-tables",
        "-c",
        "main.cc",
    ]));
    ok(temp.linker().args(["-dead_strip", "main.o"]));
    assert_eq!(
        ok(&mut Command::new(temp.0.join("app"))).stdout,
        b"main\nstatic destructor\n"
    );
}

#[test]
fn dispatches_objective_c_messages_through_native_selector_stubs() {
    let temp = Temp::new();
    fs::write(
        temp.0.join("main.m"),
        r#"
        #import <Foundation/Foundation.h>
        __asm__(".linker_option \"-framework\", \"Foundation\"");
        int main(void) {
            @autoreleasepool {
                NSString *value = [NSString stringWithUTF8String:"Mitts Link"];
                return [value length] != 10;
            }
        }
    "#,
    )
    .unwrap();
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-O1",
        "-fobjc-msgsend-selector-stubs",
        "-c",
        "main.m",
    ]));
    let undefined = ok(Command::new("nm")
        .current_dir(&temp.0)
        .args(["-u", "main.o"]));
    assert!(String::from_utf8_lossy(&undefined.stdout).contains("_objc_msgSend$length"));
    ok(temp.linker().args(["-dead_strip", "-lobjc", "main.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn a_selector_stub_can_pull_the_message_sender_from_an_archive() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int sender(void) __asm__(\"_objc_msgSend$probe\"); int main(void) { return sender() != 42; }",
    );
    temp.compile("provider", "int objc_msgSend(void) { return 42; }");
    ok(Command::new("ar")
        .current_dir(&temp.0)
        .args(["rcs", "libprovider.a", "provider.o"]));
    ok(temp.linker().args(["main.o", "libprovider.a"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn selector_stubs_supply_image_info_for_a_c_caller() {
    let temp = Temp::new();
    temp.compile(
        "main",
        r#"
        __asm__(".linker_option \"-framework\", \"Foundation\"");
        extern void *objc_getClass(const char *);
        extern void *objc_autoreleasePoolPush(void);
        extern void objc_autoreleasePoolPop(void *);
        extern void *make(void *, void *, const char *)
            __asm__("_objc_msgSend$stringWithUTF8String:");
        extern unsigned long length(void *) __asm__("_objc_msgSend$length");
        int main(void) {
            void *pool = objc_autoreleasePoolPush();
            void *value = make(objc_getClass("NSString"), 0, "Mitts");
            int result = length(value) != 5;
            objc_autoreleasePoolPop(pool);
            return result;
        }
        "#,
    );
    let input = ok(Command::new("otool")
        .current_dir(&temp.0)
        .args(["-l", "main.o"]));
    assert!(!String::from_utf8_lossy(&input.stdout).contains("__objc_imageinfo"));
    ok(temp.linker().args(["-dead_strip", "-lobjc", "main.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn rebases_a_pointer_with_the_darwin_rtti_tag() {
    let temp = Temp::new();
    temp.compile(
        "main",
        r#"
        #include <stdint.h>
        int target = 42;
        extern uintptr_t tagged;
        int main(void) {
            return (tagged ^ (UINT64_C(1) << 63)) != (uintptr_t)&target;
        }
        "#,
    );
    fs::write(
        temp.0.join("tagged.s"),
        ".section __DATA,__const\n.p2align 3\n.globl _tagged\n_tagged:\n.quad _target + 0x8000000000000000\n",
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "tagged.s"]));
    ok(temp.linker().args(["main.o", "tagged.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn compact_unwind_records_describe_their_own_weak_code() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int probe(void); int main(void) { return probe() != 42; }",
    );
    for (name, padding) in [("one.s", ""), ("two.s", "nop\nnop\n")] {
        fs::write(
            temp.0.join(name),
            format!(
                r#"
            .text
            .globl _probe
            .weak_definition _probe
        _probe:
            {padding}
            mov w0, #42
            ret
        Lend:
            .section __LD,__compact_unwind,regular,debug
            .p2align 3
            .quad _probe
            .long Lend - _probe
            .long 0x02000000
            .quad 0
            .quad 0
        "#
            ),
        )
        .unwrap();
        ok(Command::new("clang")
            .current_dir(&temp.0)
            .args(["-arch", "arm64", "-c", name]));
    }
    ok(temp.linker().args(["main.o", "one.o", "two.o"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn an_archive_autolink_follows_explicit_inputs_in_the_next_pass() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int entry(void); int main(void) { return entry() != 17; }",
    );
    temp.compile("early", "int select_value(void) { return 17; }");
    temp.compile("auto", "int select_value(void) { return 42; }");
    temp.compile(
        "entry",
        r#"
        __asm__(".linker_option \"-lcurrent\"");
        extern int select_value(void);
        int entry(void) { return select_value(); }
        "#,
    );
    for (lib, object) in [
        ("libearly.a", "early.o"),
        ("libentry.a", "entry.o"),
        ("libcurrent.a", "auto.o"),
    ] {
        ok(Command::new("ar")
            .current_dir(&temp.0)
            .args(["rcs", lib, object]));
    }
    ok(temp
        .linker()
        .args(["-L.", "main.o", "libearly.a", "libentry.a"]));
    ok(&mut Command::new(temp.0.join("app")));
}

#[test]
fn a_regular_weak_definition_overrides_a_common_in_either_order() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int value; int main(void) {return value != 17;}",
    );
    temp.compile("weak", "__attribute__((weak)) int value = 17;");
    fs::write(temp.0.join("tentative.c"), "int value;").unwrap();
    ok(Command::new("clang").current_dir(&temp.0).args([
        "-arch",
        "arm64",
        "-fcommon",
        "-c",
        "tentative.c",
    ]));
    for (first, second) in [("tentative.o", "weak.o"), ("weak.o", "tentative.o")] {
        ok(temp.linker().args(["main.o", first, second]));
        ok(&mut Command::new(temp.0.join("app")));
    }
}

#[test]
fn an_autolinked_object_can_supply_a_symbol_before_the_next_archive_member() {
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int entry(void); int main(void) { return entry() != 42; }",
    );
    temp.compile(
        "entry",
        r#"
        __asm__(".linker_option \"-framework\", \"Probe\"");
        extern int select_value(void);
        int entry(void) { return select_value(); }
        "#,
    );
    temp.compile("explicit", "int select_value(void) { return 17; }");
    temp.compile("implicit", "int select_value(void) { return 42; }");
    fs::create_dir(temp.0.join("Probe.framework")).unwrap();
    fs::copy(
        temp.0.join("implicit.o"),
        temp.0.join("Probe.framework/Probe"),
    )
    .unwrap();
    for (lib, object) in [("libentry.a", "entry.o"), ("libexplicit.a", "explicit.o")] {
        ok(Command::new("ar")
            .current_dir(&temp.0)
            .args(["rcs", lib, object]));
    }
    ok(temp
        .linker()
        .args(["-F.", "main.o", "libentry.a", "libexplicit.a"]));
    ok(&mut Command::new(temp.0.join("app")));
}

/*
 * Mitts Link — Differential checks for executable section growth
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{assert_reference, incremental, ok, Temp};

#[test]
fn code_can_resize_its_tail_without_overwriting_an_existing_call() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (length, reused) in [
        (12, false),
        (50, true),
        (1, true),
        (160, false),
        (160, true),
    ] {
        let input = dir.assemble(
            "code",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                lea work_end(%rip),%rcx
                call work
                mov %eax,%edi
                mov $60,%eax
                syscall

                .section .text.work,"ax",@progbits
                .globl work
                .type work,@function
            work:
                call helper
                .fill {length},1,0x90
                ret
                .size work,.-work
                .globl work_end
                .set work_end,work+7
                .type work_end,@notype
                .size work_end,0

                .section .text.anchor,"ax",@progbits
                .balign 128
            helper:
                mov $42,%eax
                ret
                "#
            ),
        );
        assert_eq!(
            incremental(&dir, std::slice::from_ref(&input), &state),
            reused,
            "length {length}"
        );
        assert_reference(&dir, &[input], 42);
    }
}

#[test]
fn a_saved_entry_must_still_be_inside_its_resized_code_section() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = |body| {
        dir.assemble(
            "entry",
            &format!(
                r#"
            .text
            lea anchor(%rip),%rcx
            .fill 25,1,0x90
            .globl _start
        _start:
            {body}

            .section .text.anchor,"ax",@progbits
            .balign 128
        anchor:
            ret
            "#
            ),
        )
    };
    let original = input("mov $42,%edi\nmov $60,%eax\nsyscall");
    assert!(!incremental(&dir, std::slice::from_ref(&original), &state));
    assert_reference(&dir, &[original], 42);
    let previous = std::fs::read(dir.0.join("a.out")).unwrap();

    let output = dir
        .link(&[input("")])
        .args(["--gc-sections", "--incremental-state"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("entry _start is outside executable code")
    );
    assert_eq!(std::fs::read(dir.0.join("a.out")).unwrap(), previous);
}

#[test]
fn existing_unwind_records_make_a_saved_code_slot_grow_only() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (length, reused) in [(12, false), (50, true), (1, false), (1, true)] {
        let input = dir.assemble(
            "with_frame",
            &format!(
                r#"
                .text
                .globl _start
            _start:
                call work
                mov %eax,%edi
                mov $60,%eax
                syscall

                .section .text.work,"ax",@progbits
            work:
                .cfi_startproc
                call helper
                ret
                .cfi_endproc
                .fill {length},1,0x90

                .section .text.anchor,"ax",@progbits
                .balign 256
            helper:
                mov $42,%eax
                ret
                "#
            ),
        );
        assert_eq!(
            incremental(&dir, std::slice::from_ref(&input), &state),
            reused,
            "length {length}"
        );
        assert_reference(&dir, &[input], 42);
    }
}

#[test]
fn a_weak_entry_definition_that_lost_selection_can_reach_its_section_end() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let lead = dir.assemble(
        "strong_entry",
        ".text\n.globl _start\n_start: lea retained(%rip),%rcx\nmov $42,%edi\nmov $60,%eax\nsyscall\n",
    );
    for (tail, reused) in [("ret", false), ("", true)] {
        let weak = dir.assemble(
            "weak_entry",
            &format!(
                ".section .text.weak,\"ax\",@progbits\n.globl retained\n\
                 retained: lea anchor(%rip),%rcx\n.fill 25,1,0x90\n\
                 .weak _start\n_start: {tail}\n\
                 .section .text.anchor,\"ax\",@progbits\n.balign 256\nanchor: ret\n"
            ),
        );
        let inputs = [lead.clone(), weak];
        assert_eq!(incremental(&dir, &inputs, &state), reused);
        assert_reference(&dir, &inputs, 42);
    }
}

#[test]
fn selected_loader_callbacks_must_still_be_inside_their_sections() {
    for name in ["_init", "_fini"] {
        let dir = Temp::new();
        let state = dir.0.join("layout");
        let output = dir.0.join("a.out");
        let version = dir.0.join("local.map");
        std::fs::write(&version, "{ local: *; };\n").unwrap();
        let input = |tail| {
            dir.assemble(
                "callback",
                &format!(
                    ".section .text.callback,\"ax\",@progbits\nlea anchor(%rip),%rcx\n\
                 .fill 25,1,0x90\n.globl {name}\n{name}: {tail}\n\
                 .section .text.anchor,\"ax\",@progbits\n.balign 256\nanchor: ret\n"
                ),
            )
        };
        let invoke = |tail| {
            let input = input(tail);
            let mut command = dir.link(&[input]);
            command
                .env("MITTS_LINK_TRACE", "1")
                .args(["-shared", "--gc-sections", "--version-script"])
                .arg(&version)
                .arg("--incremental-state")
                .arg(&state);
            command
        };
        ok(&mut invoke("ret"));
        let result = ok(&mut invoke("nop\nret"));
        assert!(String::from_utf8_lossy(&result.stdout).contains("reused incremental layout"));
        let previous = std::fs::read(&output).unwrap();
        let invalid = invoke("").output().unwrap();
        assert!(!invalid.status.success());
        assert!(String::from_utf8_lossy(&invalid.stderr)
            .contains(&format!("{name} must refer to executable startup code")));
        assert_eq!(std::fs::read(output).unwrap(), previous);
    }
}

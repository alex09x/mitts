/*
 * Mitts Build — RISC-V PIE arithmetic relocation regression
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::process::Command;

use super::{assemble, execute, Temp, RISCV64};

#[test]
fn riscv64_pie_requires_arithmetic_to_cancel_the_load_address() {
    let runner = std::env::var_os(RISCV64.runner);
    if !RISCV64.native && runner.is_none() {
        return;
    }
    let temp = Temp::new();
    let executable = temp.0.join("fixture");
    let program = r#"
        .globl _start
    _start:
    .Laddress:
        auipc t0, %pcrel_hi(value)
        ld a0, %pcrel_lo(.Laddress)(t0)
        li a7, 93
        ecall
        .data
        .p2align 3
    value:
        .dword 0
    first:
        .space 42
    last:
        .byte 0
    "#;
    for (name, relocations, succeeds) in [
        ("add", ".reloc value, R_RISCV_ADD64, last", false),
        ("set", ".reloc value, R_RISCV_SET32, last", false),
        (
            "difference",
            ".reloc value, R_RISCV_ADD64, last\n.reloc value, R_RISCV_SUB64, first",
            true,
        ),
    ] {
        let source = format!("{program}\n{relocations}\n");
        let object = assemble(&temp.0, &RISCV64, name, &source);
        let output = Command::new(env!("CARGO_BIN_EXE_mitts-link"))
            .args([
                "-m",
                "elf64lriscv",
                "-pie",
                "--dynamic-linker",
                "/lib/ld-linux-riscv64-lp64d.so.1",
                "-o",
            ])
            .arg(&executable)
            .arg(object)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), succeeds, "{name}: {output:?}");
        if !succeeds {
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("depends on the image load address"),
                "{name}: {output:?}"
            );
        }
    }
    let result = execute(runner, &executable);
    assert_eq!(result.status.code(), Some(42), "{result:?}");
}

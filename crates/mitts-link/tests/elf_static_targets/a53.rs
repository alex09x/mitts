/*
 * Mitts Build — Cortex-A53 linker placement regression
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::process::Command;

use super::{assemble, execute, ok, Temp, ARM64};

#[test]
fn cortex_a53_workaround_moves_adrp_away_from_the_page_boundary() {
    let runner = std::env::var_os(ARM64.runner);
    if !ARM64.native && runner.is_none() {
        return;
    }
    let temp = Temp::new();
    let object = assemble(
        &temp.0,
        &ARM64,
        "boundary",
        r#"
        .text
        .space 0xed8
        .globl _start
    _start:
        adrp x1, number
        ldr w0, [x1, :lo12:number]
        mov x8, #93
        svc #0
        .data
    number:
        .word 42
    "#,
    );
    let image = temp.0.join("fixture");
    let link = |fix: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts-link"));
        command
            .args(["-m", ARM64.emulation, "-static", fix, "-o"])
            .arg(&image)
            .arg(&object);
        ok(&mut command);
        let bytes = fs::read(&image).unwrap();
        u64::from_le_bytes(bytes[24..32].try_into().unwrap()) & 0xfff
    };
    assert_eq!(link("--no-fix-cortex-a53-843419"), 0xff8);
    assert!(link("--fix-cortex-a53-843419") < 0xff8);
    let result = execute(runner, &image);
    assert_eq!(result.status.code(), Some(42), "{result:?}");
}

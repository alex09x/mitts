/*
 * Mitts Link — Differential checks for resizing framed functions
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::path::PathBuf;

use super::{assert_reference, incremental, Temp};

#[test]
fn code_growth_reuses_the_layout_and_updates_the_frame_range_and_instructions() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = function(&dir, 12);
    let old = fs::read(&input).unwrap();
    let old_frame = fde(&old);
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));

    let input = function(&dir, 48);
    let grown = fs::read(&input).unwrap();
    let grown_frame = fde(&grown);
    assert_eq!(old_frame.len(), grown_frame.len());
    assert_ne!(&old_frame[12..16], &grown_frame[12..16]);
    assert_ne!(&old_frame[17..], &grown_frame[17..]);
    assert!(incremental(&dir, std::slice::from_ref(&input), &state));
    assert_reference(&dir, &[input], 42);

    let input = function(&dir, 12);
    assert!(incremental(&dir, std::slice::from_ref(&input), &state));
    assert_reference(&dir, &[input], 42);
}

#[test]
fn changing_only_the_frame_range_cannot_bypass_code_extent_validation() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = function(&dir, 12);
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    let output = dir.0.join("a.out");
    let previous = fs::read(&output).unwrap();
    let mut bytes = fs::read(&input).unwrap();
    let at = fde(&bytes).as_ptr() as usize - bytes.as_ptr() as usize + 12;
    let length = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    bytes[at..at + 4].copy_from_slice(&(length + 1).to_le_bytes());
    fs::write(&input, &bytes).unwrap();

    let result = dir
        .link(&[input])
        .args(["--gc-sections", "--incremental-state"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("needs each FDE to describe a range in one executable input section"),
        "{stderr}"
    );
    assert_eq!(fs::read(output).unwrap(), previous);
}

fn function(dir: &Temp, tail: usize) -> PathBuf {
    dir.assemble(
        "framed",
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
            .type work,@function
        work:
            .cfi_startproc
            push %rbx
            .cfi_adjust_cfa_offset 8
            .cfi_rel_offset %rbx,0
            call helper
            .fill {tail},1,0x90
            pop %rbx
            .cfi_restore %rbx
            .cfi_adjust_cfa_offset -8
            ret
            .cfi_endproc
            .size work,.-work

            .section .text.anchor,"ax",@progbits
            .balign 256
        helper:
            mov $42,%eax
            ret
            "#
        ),
    )
}

fn fde(bytes: &[u8]) -> &[u8] {
    let table = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(bytes[60..62].try_into().unwrap()) as usize;
    let names = u16::from_le_bytes(bytes[62..64].try_into().unwrap()) as usize;
    let headers = bytes[table..table + count * 64].as_chunks::<64>().0;
    let strings = section(bytes, &headers[names]);
    let header = headers
        .iter()
        .find(|header| {
            let name = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
            strings[name..].starts_with(b".eh_frame\0")
        })
        .unwrap();
    let frames = section(bytes, header);
    let first = u32::from_le_bytes(frames[..4].try_into().unwrap()) as usize + 4;
    let size = u32::from_le_bytes(frames[first..first + 4].try_into().unwrap()) as usize + 4;
    &frames[first..first + size]
}

fn section<'a>(bytes: &'a [u8], header: &[u8; 64]) -> &'a [u8] {
    let off = u64::from_le_bytes(header[24..32].try_into().unwrap()) as usize;
    let len = u64::from_le_bytes(header[32..40].try_into().unwrap()) as usize;
    &bytes[off..off + len]
}

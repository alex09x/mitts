/*
 * Mitts Link — ELF objects with extended section numbering
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::fmt::Write;
use std::fs;
use std::process::Command;

/// Large Rust test objects have 0xff00 sections or more. Their ELF header then keeps
/// the section count and name table index in section 0, and a symbol in a section past
/// 0xfeff carries SHN_XINDEX with its index in `.symtab_shndx`.
#[test]
fn links_an_object_with_more_sections_than_st_shndx_can_hold() {
    let dir = Temp::new();
    let mut source = String::from(
        r#"
        .text
        .globl _start
    _start:
        call far
        mov %eax, %edi
        mov $60, %eax
        syscall
    "#,
    );
    for i in 0..0xff10 {
        writeln!(source, ".section .text.pad{i},\"ax\",@progbits\nnop").unwrap();
    }
    source.push_str(
        r#"
        .section .text.far,"ax",@progbits
        .globl far
    far:
        mov $42, %eax
        ret
        .section .note.GNU-stack,"",@progbits
    "#,
    );
    let object = dir.assemble("many", &source);
    let header = fs::read(&object).unwrap();
    assert_eq!(
        &header[60..62],
        &[0, 0],
        "the object must use extended numbering"
    );
    for gc in [false, true] {
        let mut link = dir.link(std::slice::from_ref(&object));
        if gc {
            link.arg("--gc-sections");
        }
        ok(&mut link);
        let run = Command::new(dir.0.join("a.out")).output().unwrap();
        assert_eq!(run.status.code(), Some(42), "gc-sections: {gc}");
    }
}

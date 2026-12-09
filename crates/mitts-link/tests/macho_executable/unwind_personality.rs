/*
 * Mitts Link — Mach-O DWARF CIE personality pointers
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{fs, path::Path, process::Command};

use super::{ok, Temp};

#[test]
fn dwarf_cie_personality_pointers_reach_their_got_slot() {
    let temp = Temp::new();
    // The personality is defined in another object, as rust_eh_personality is
    // for every Rust object but one, so the CIE refers to it as external.
    temp.compile(
        "main",
        concat!(
            "extern int probe(void); void probe_personality(void) {} ",
            "int main(void) { return probe() != 42; }",
        ),
    );
    // The escape keeps compact unwind from describing _probe, so its FDE and the
    // CIE with the personality stay in __eh_frame, as with Rust's functions.
    fs::write(
        temp.0.join("probe.s"),
        r#"
        .text
        .globl _probe
        .p2align 2
    _probe:
        .cfi_startproc
        .cfi_personality 155, _probe_personality
        .cfi_escape 0x2e, 0x00
        mov w0, #42
        ret
        .cfi_endproc
        "#,
    )
    .unwrap();
    ok(Command::new("clang")
        .current_dir(&temp.0)
        .args(["-arch", "arm64", "-c", "probe.s"]));
    // Apple clang 17 leaves -offset in the personality field; the LLVM in rustc
    // 1.99 leaves -offset - 2^30. ARM64_RELOC_POINTER_TO_GOT carries no addend,
    // so either must give the same pointer.
    let object = temp.0.join("probe.o");
    let in_object = sections(&object);
    let (_, eh_frame) = in_object
        .iter()
        .find(|(name, _)| name == "__eh_frame")
        .unwrap();
    let relocations = ok(Command::new("otool").arg("-r").arg(&object));
    let field = String::from_utf8_lossy(&relocations.stdout)
        .lines()
        .map(str::split_whitespace)
        .map(Iterator::collect::<Vec<_>>)
        .find(|words| words.len() == 7 && words[1..5] == ["1", "2", "1", "7"])
        .map(|words| u64::from_str_radix(words[0], 16).unwrap())
        .unwrap();
    let mut bytes = fs::read(&object).unwrap();
    let at = (eh_frame.2 + field) as usize;
    let placeholder = -(field as i32) - (1 << 30);
    bytes[at..at + 4].copy_from_slice(&placeholder.to_le_bytes());
    fs::write(&object, bytes).unwrap();
    ok(temp.linker().args(["main.o", "probe.o"]));
    ok(&mut Command::new(temp.0.join("app")));
    let got: Vec<(u64, u64)> = sections(&temp.0.join("app"))
        .into_iter()
        .filter(|(name, _)| name.contains("got"))
        .map(|(_, (address, size, _))| (address, size))
        .collect();
    let frames = ok(Command::new("dwarfdump")
        .args(["--eh-frame"])
        .arg(temp.0.join("app")));
    let personalities: Vec<u64> = String::from_utf8_lossy(&frames.stdout)
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Personality Address:"))
        .map(|value| u64::from_str_radix(value.trim(), 16).unwrap())
        .collect();
    assert!(!personalities.is_empty(), "no CIE with a personality");
    for address in personalities {
        assert!(
            got.iter()
                .any(|&(start, size)| (start..start + size).contains(&address)),
            "personality pointer {address:#x} is outside the GOT {got:x?}"
        );
    }
}

/// Each section of a Mach-O file as reported by `otool -l`: its name with its address,
/// size and file offset.
fn sections(file: &Path) -> Vec<(String, (u64, u64, u64))> {
    let layout = ok(Command::new("otool").arg("-l").arg(file));
    let layout = String::from_utf8_lossy(&layout.stdout).into_owned();
    let lines: Vec<&str> = layout.lines().map(str::trim).collect();
    let value = |at: usize, name: &str| {
        let text = lines[at].strip_prefix(name).unwrap().trim();
        match text.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).unwrap(),
            None => text.parse().unwrap(),
        }
    };
    (0..lines.len())
        .filter_map(|i| {
            let name = lines[i].strip_prefix("sectname")?.trim().to_string();
            Some((
                name,
                (
                    value(i + 2, "addr"),
                    value(i + 3, "size"),
                    value(i + 4, "offset"),
                ),
            ))
        })
        .collect()
}

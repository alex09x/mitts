/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{ok, Temp};
use std::{fs, process::Command};

#[test]
fn keeps_the_first_weak_definition_until_a_strong_one_is_selected() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call answer\nmov %eax,%edi\nmov $60,%eax\nsyscall\n",
    );
    let first = dir.assemble("first", ".weak answer\nanswer: mov $17,%eax\nret\n");
    let second = dir.assemble("second", ".weak answer\nanswer: mov $23,%eax\nret\n");
    let strong = dir.assemble(
        "strong",
        ".globl answer\nanswer: mov $42,%eax\nret\n.globl keep\nkeep: ret\n",
    );
    let request = dir.assemble("request", ".globl keep\n");
    let archive = dir.archive("libstrong.a", "rcs", &[strong]);
    let reference = dir.0.join("reference");
    for (inputs, expected) in [
        (vec![start.clone(), first.clone(), second.clone()], 17),
        (vec![start.clone(), second.clone(), first.clone()], 23),
        (vec![start, first, second, request, archive], 42),
    ] {
        ok(Command::new("ld").arg("-o").arg(&reference).args(&inputs));
        ok(&mut dir.link(&inputs));
        assert_eq!(
            Command::new(&reference).status().unwrap().code(),
            Some(expected)
        );
        assert_eq!(
            Command::new(dir.0.join("a.out")).status().unwrap().code(),
            Some(expected)
        );
    }
}

#[test]
fn archive_follows_a_strong_reference_without_a_relocation() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start, hook\n_start: mov $60, %eax\nxor %edi, %edi\nsyscall\n",
    );
    let sentinel = "archive member chosen by strong symbol only";
    let hook = dir.assemble(
        "hook",
        &format!(".globl hook\n.section .rodata\nhook: .ascii \"{sentinel}\"\n"),
    );
    let archive = dir.archive("libhook.a", "rcs", &[hook]);
    ok(&mut dir.link(&[start, archive]));
    let output = dir.0.join("a.out");
    let image = fs::read(&output).unwrap();
    assert!(image
        .windows(sentinel.len())
        .any(|window| window == sentinel.as_bytes()));
    ok(&mut Command::new(output));
}

#[test]
fn finishes_a_forward_pass_before_extracting_earlier_members() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call b\ncall c\nmov $60, %eax\nxor %edi, %edi\nsyscall\n",
    );
    let a = dir.assemble("a", ".globl x\nx: ret\n");
    let b = dir.assemble("b", ".globl b\nb: call x\nret\n");
    let c = dir.assemble("c", ".globl c, x\nc: ret\nx: ret\n");
    let archive = dir.archive("libtest.a", "rcs", &[a, b, c]);
    ok(&mut dir.link(&[start, archive]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn selects_the_next_provider_in_the_current_forward_pass() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call b\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let a = dir.assemble("a", ".globl x\nx: mov $17, %eax\nret\n");
    let b = dir.assemble("b", ".globl b\nb: call x\nret\n");
    let c = dir.assemble("c", ".globl x\nx: xor %eax, %eax\nret\n");
    let archive = dir.archive("libtest.a", "rcs", &[a, b, c]);
    ok(&mut dir.link(&[start, archive]));
    ok(&mut Command::new(dir.0.join("a.out")));
}

#[test]
fn visits_a_reordered_symbol_index_in_its_encoded_order() {
    let dir = Temp::new();
    let start = |target: &str| {
        dir.assemble(
            target,
            &format!(
                ".globl _start\n_start: call {target}\nmov %eax, %edi\nmov $60, %eax\nsyscall\n"
            ),
        )
    };
    let direct = start("x");
    let through = start("b");
    let a = dir.assemble("first-provider", ".globl x\nx: mov $17, %eax\nret\n");
    let b = dir.assemble("middle-member", ".globl b\nb: call x\nret\n");
    let c = dir.assemble("last-provider", ".globl x\nx: mov $23, %eax\nret\n");
    let archive = dir.archive("libtest.a", "rcs", &[a, b, c]);
    let mut data = fs::read(&archive).unwrap();
    assert_eq!(&data[8..24], b"/               ");
    assert_eq!(&data[68..72], &[0, 0, 0, 3]);
    assert_eq!(&data[84..90], b"x\0b\0x\0");
    // Swap the two x providers in the index, keeping the physical members in place.
    let first: [u8; 4] = data[72..76].try_into().unwrap();
    let last: [u8; 4] = data[80..84].try_into().unwrap();
    data[72..76].copy_from_slice(&last);
    data[80..84].copy_from_slice(&first);
    fs::write(&archive, data).unwrap();
    for (entry, expected) in [(direct, 23), (through, 17)] {
        ok(&mut dir.link(&[entry, archive.clone()]));
        let result = Command::new(dir.0.join("a.out")).status().unwrap();
        assert_eq!(result.code(), Some(expected));
    }
}

#[test]
fn rejects_name_offsets_inside_long_names() {
    let dir = Temp::new();
    let entry = dir.assemble(
        "startup_object_with_long_filename",
        ".globl _start\n_start: ret\n",
    );
    let archive = dir.archive("libentry.a", "rcs", &[entry]);
    let mut bytes = fs::read(&archive).unwrap();
    let member_field = b"/0              ";
    let position = bytes
        .windows(member_field.len())
        .position(|window| window == member_field)
        .unwrap();
    bytes[position + 1] = b'1';
    fs::write(&archive, bytes).unwrap();
    let result = dir.link(&[archive]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr)
        .contains("archive name offset 1 does not point to a name"));
}

#[test]
fn links_large_archives_with_the_same_bytes_as_small_archives() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call value\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let value = dir.assemble("value", ".globl value\nvalue: xor %eax, %eax\nret\n");
    let unneeded = dir.assemble(
        "unused_object_with_a_long_member_name",
        ".text\n.globl unused\nunused: ret\n.section .rodata\n.zero 1048576\n",
    );
    let small = dir.archive("libsmall.a", "rcs", std::slice::from_ref(&value));
    let large = dir.archive("liblarge.a", "rcs", &[unneeded, value]);
    let executable = dir.0.join("a.out");
    ok(&mut dir.link(&[start.clone(), small]));
    let previous = fs::read(&executable).unwrap();
    ok(&mut dir.link(&[start, large]));
    assert_eq!(fs::read(&executable).unwrap(), previous);
    ok(&mut Command::new(executable));
}

#[test]
fn prepares_archive_members_without_selecting_them_or_losing_cache_inputs() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call value\nmov %eax,%ebx\ncall bonus\nadd %eax,%ebx\n\
         call keeper\nadd %eax,%ebx\nmov %ebx,%edi\nmov $60,%eax\nsyscall\n",
    );
    let both = dir.assemble(
        "both",
        ".globl value,bonus\nvalue: mov $17,%eax\nret\nbonus: mov $23,%eax\nret\n",
    );
    let bad = dir.assemble(
        "bad",
        ".globl bonus\nbonus: ret\n.section .debug_info\n.zero 131072\n",
    );
    let keeper = dir.assemble(
        "keeper",
        ".globl keeper\nkeeper: mov $2,%eax\nret\n.section .debug_info\n.zero 131072\n",
    );
    let archive = dir.archive("libchoices.a", "rcs", &[both, bad, keeper]);
    let mut bytes = fs::read(&archive).unwrap();
    assert_eq!(&bytes[68..72], &[0, 0, 0, 4]);
    assert_eq!(&bytes[88..113], b"value\0bonus\0bonus\0keeper\0");
    let first: [u8; 4] = bytes[76..80].try_into().unwrap();
    let second: [u8; 4] = bytes[80..84].try_into().unwrap();
    bytes[76..80].copy_from_slice(&second);
    bytes[80..84].copy_from_slice(&first);
    // The early definition of value also supplies bonus. The unused first
    // index entry for bonus points to an object that fails ELF parsing.
    let broken_header = u32::from_be_bytes(second) as usize + 60;
    assert_eq!(&bytes[broken_header..broken_header + 4], b"\x7fELF");
    bytes[broken_header + 40..broken_header + 48].fill(255);
    fs::write(&archive, &bytes).unwrap();

    let inputs = [start, archive.clone()];
    let output = dir.0.join("a.out");
    let image = || fs::read(&output).unwrap();
    let build = || {
        ok(dir
            .link(&inputs)
            .args(["--incremental-state"])
            .arg(dir.0.join("layout"))
            .env("MITTS_LINK_TRACE", "1"))
        .stdout
        .starts_with(b"mitts-link: reused incremental layout")
    };
    ok(&mut dir.link(&inputs));
    let original = image();
    assert_eq!(Command::new(&output).status().unwrap().code(), Some(42));
    assert!(!build());
    assert_eq!(image(), original);
    assert!(build());
    assert_eq!(image(), original);

    let keeper_code = bytes
        .windows(6)
        .position(|part| part == [0xb8, 2, 0, 0, 0, 0xc3])
        .unwrap();
    bytes[keeper_code + 1] = 3;
    fs::write(archive, bytes).unwrap();
    assert!(!build());
    assert_eq!(Command::new(&output).status().unwrap().code(), Some(43));
}

#[test]
fn links_only_required_sections_from_a_large_selected_member() {
    let dir = Temp::new();
    let start = dir.assemble(
        "start",
        ".globl _start\n_start: call value\nmov %eax, %edi\nmov $60, %eax\nsyscall\n",
    );
    let source = r#"
        .section .text.value,"ax",@progbits
        .globl value
        value: mov number(%rip),%eax
        ret
        .section .rodata.value,"a",@progbits
        number: .long 42
    "#;
    let small = dir.assemble("small", source);
    let large = dir.assemble(
        "large",
        &format!("{source}\n.section .debug_info\n.quad value\n.zero 1048576\n"),
    );
    let executable = dir.0.join("a.out");
    let small = dir.archive("small.a", "rcs", &[small]);
    ok(dir.link(&[start.clone(), small]).arg("--gc-sections"));
    let expected = fs::read(&executable).unwrap();
    ok(dir
        .link(&[start.clone(), large.clone()])
        .arg("--gc-sections"));
    assert_eq!(fs::read(&executable).unwrap(), expected);
    let large = dir.archive("large.a", "rcs", &[large]);
    ok(dir.link(&[start, large]).arg("--gc-sections"));
    assert_eq!(fs::read(&executable).unwrap(), expected);
    assert_eq!(Command::new(executable).status().unwrap().code(), Some(42));
}

#[test]
fn rejects_truncated_unselected_members_of_large_archives() {
    let dir = Temp::new();
    let start = dir.assemble("start", ".globl _start\n_start: ret\n");
    let unneeded = dir.assemble(
        "unused",
        ".globl unused\nunused: ret\n.section .rodata\n.zero 1048576\n",
    );
    let archive = dir.archive("liblarge.a", "rcs", &[unneeded]);
    let file = fs::OpenOptions::new().write(true).open(&archive).unwrap();
    file.set_len(file.metadata().unwrap().len() - 8).unwrap();
    let executable = dir.0.join("a.out");
    fs::write(&executable, b"previous").unwrap();
    let result = dir.link(&[start, archive]).output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("truncated ELF data or out-of-range offset"),
        "{stderr}"
    );
    assert_eq!(fs::read(executable).unwrap(), b"previous");
}

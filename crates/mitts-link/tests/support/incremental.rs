/*
 * Mitts Link — Differential checks for incremental layout reuse
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{ok, Temp};

#[path = "incremental/archive_hints.rs"]
mod archive_hints;
#[path = "incremental/code_growth.rs"]
mod code_growth;
#[path = "incremental/frame_growth.rs"]
mod frame_growth;
#[path = "incremental/history.rs"]
mod history;
#[path = "incremental/padding_growth.rs"]
mod padding_growth;
#[path = "incremental/proof_capture.rs"]
mod proof_capture;
#[path = "incremental/reflow.rs"]
mod reflow;
#[path = "incremental/repair.rs"]
mod repair;
#[path = "incremental/reserved_space.rs"]
mod reserved_space;
#[path = "incremental/state_format.rs"]
mod state_format;
#[path = "incremental/string_labels.rs"]
mod string_labels;

#[test]
fn patches_changed_text_without_overwriting_a_relocation() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let helper = dir.assemble("helper", ".globl helper\nhelper: mov $20,%eax\nret\n");
    let library = dir.archive("libhelper.a", "rcs", &[helper]);
    let original = entry(&dir, "helper", 11);
    assert!(!incremental(&dir, &[original, library.clone()], &state));
    assert!(state_file(&state).is_file());

    let changed = entry(&dir, "helper", 22);
    let inputs = [changed, library];
    assert!(incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 42);
}

#[test]
fn private_llvm_renames_require_the_same_binding_across_objects() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let start = llvm_entry(&dir, 123456789012, 11);
    let provider = llvm_provider(&dir, "provider", 123456789012, 20);
    assert!(!incremental(
        &dir,
        &[start.clone(), provider.clone()],
        &state
    ));
    let previous = fs::read(dir.0.join("a.out")).unwrap();

    // The suffix ends with the same witness bytes. Verification still has to
    // establish that the reference follows the renamed definition.
    llvm_provider(&dir, "provider", 223456789012, 20);
    let rejected = dir
        .link(&[start.clone(), provider.clone()])
        .args(["--incremental-state"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr)
        .contains("undefined symbol answer.llvm.123456789012"));
    assert_eq!(fs::read(dir.0.join("a.out")).unwrap(), previous);

    llvm_entry(&dir, 223456789012, 22);
    let inputs = [start, provider];
    assert!(incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 42);

    llvm_entry(&dir, 323456789014, 33);
    llvm_provider(&dir, "provider", 323456789014, 20);
    assert!(incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 53);
}

#[test]
fn comdat_signatures_remain_literal_even_for_private_names() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let group = |suffix| {
        dir.assemble(
            "provider",
            &format!(
                ".section .text.answer,\"axG\",@progbits,answer.llvm.{suffix},comdat\n\
                 .globl answer.llvm.{suffix}\n.hidden answer.llvm.{suffix}\n\
                 answer.llvm.{suffix}: mov $20,%eax\nret\n"
            ),
        )
    };
    let inputs = [llvm_entry(&dir, 314159, 11), group(314159)];
    assert!(!incremental(&dir, &inputs, &state));
    llvm_entry(&dir, 27, 22);
    group(27);
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 42);
}

#[test]
fn a_new_private_name_cannot_capture_a_previously_unused_archive_member() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let archive_object = llvm_provider(&dir, "archive", 1618, 66);
    let archive = dir.archive("libchoice.a", "rcs", &[archive_object]);
    let start = llvm_entry(&dir, 314159, 11);
    let provider = llvm_provider(&dir, "provider", 314159, 20);
    let inputs = [start, archive, provider];
    assert!(!incremental(&dir, &inputs, &state));

    llvm_entry(&dir, 1618, 11);
    llvm_provider(&dir, "provider", 1618, 20);
    let rejected = dir
        .link(&inputs)
        .args(["--incremental-state"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("duplicate symbol answer.llvm.1618"));
}

#[test]
fn dependency_and_relocation_changes_fall_back_to_full_linking() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let helper = providers(&dir, 20);
    let library = dir.archive("libhelper.a", "rcs", &[helper]);
    let start = entry(&dir, "helper", 11);
    let inputs = [start, library.clone()];
    assert!(!incremental(&dir, &inputs, &state));
    let stamp = fs::metadata(&library).unwrap().modified().unwrap();
    let helper = providers(&dir, 25);
    dir.archive("libhelper.a", "rcs", &[helper]);
    File::open(&library).unwrap().set_modified(stamp).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 36);

    let redirected = [entry(&dir, "second", 11), library];
    assert!(!incremental(&dir, &redirected, &state));
    assert_reference(&dir, &redirected, 43);
    assert!(incremental(&dir, &redirected, &state));
}

#[test]
fn damaged_state_and_unrelated_files_do_not_affect_link_output() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let unrelated = dir.0.join("unrelated");
    fs::write(&unrelated, b"preserve this file").unwrap();
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    assert!(!incremental(&dir, &inputs, &unrelated));
    assert_eq!(fs::read(&unrelated).unwrap(), b"preserve this file");

    assert!(!incremental(&dir, &inputs, &state));
    let cached = state_file(&state);
    let mut bytes = fs::read(&cached).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(cached, bytes).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 31);
    assert!(incremental(&dir, &inputs, &state));
}

#[test]
fn a_large_saved_image_requires_intact_proofs_and_image_bytes() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let provider = dir.assemble(
        "provider",
        r#"
        .globl helper
        helper: movzbl payload(%rip),%eax
            ret
        .section .rodata.payload,"a",@progbits
        payload: .byte 20
            .zero 1048576
        "#,
    );
    let inputs = [entry(&dir, "helper", 11), provider];
    assert!(!incremental(&dir, &inputs, &state));
    assert!(incremental(&dir, &inputs, &state));
    let cached = state_file(&state);
    let original = fs::read(&cached).unwrap();
    assert!(original.len() > 1024 * 1024);

    // Corrupt the digest in the prefix, the proof data, and the image itself.
    for offset in [16, 48, original.len() - 1] {
        let mut damaged = original.clone();
        damaged[offset] ^= 1;
        fs::write(&cached, damaged).unwrap();
        assert!(!incremental(&dir, &inputs, &state));
        assert_reference(&dir, &inputs, 31);
        assert!(incremental(&dir, &inputs, &state));
    }
}

#[test]
fn bytes_in_unused_debug_sections_of_a_selected_member_are_not_hashed() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let helper = dir.assemble(
        "helper",
        r#"
        .globl helper
        helper: mov $20,%eax
            ret
        .section .debug_info
        .zero 196608
        .ascii "untouched debug region"
        .zero 196608
        "#,
    );
    let library = dir.archive("libhelper.a", "rcs", &[helper]);
    let inputs = [entry(&dir, "helper", 11), library.clone()];
    assert!(!incremental(&dir, &inputs, &state));

    let mut bytes = fs::read(&library).unwrap();
    let start = bytes
        .windows(b"untouched debug region".len())
        .position(|chunk| chunk == b"untouched debug region")
        .unwrap();
    bytes[start] = b'U';
    fs::write(library, bytes).unwrap();
    assert!(incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 31);
}

#[test]
fn a_group_writable_cache_directory_is_not_used() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Temp::new();
    let state = dir.0.join("layout");
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    assert!(!incremental(&dir, &inputs, &state));
    assert!(incremental(&dir, &inputs, &state));
    fs::set_permissions(&state, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 31);
}

#[test]
fn separate_outputs_have_separate_layouts_and_mitts_stages_share_theirs() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    for parent in [
        "debug",
        "release",
        "release/.mitts-store/cas/tmp/stage_first",
        "release/.mitts-store/cas/tmp/stage_second",
    ] {
        fs::create_dir_all(dir.0.join(parent)).unwrap();
    }
    let link = |parent| {
        let output = dir.0.join(parent).join("a.out");
        let result = ok(dir
            .link(&inputs)
            .args(["--gc-sections", "--incremental-state"])
            .env("MITTS_LINK_TRACE", "1")
            .arg(&state)
            .arg("-o")
            .arg(output));
        result
            .stdout
            .starts_with(b"mitts-link: reused incremental layout")
    };
    assert!(!link("debug"));
    assert!(!link("release"));
    assert!(link("debug"));
    assert!(link("release/.mitts-store/cas/tmp/stage_first"));
    assert!(link("release/.mitts-store/cas/tmp/stage_second"));
}

#[test]
fn a_corrupt_allocation_summary_cannot_authorize_reuse() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    assert!(!incremental(&dir, &inputs, &state));
    assert!(incremental(&dir, &inputs, &state));

    let cached = state_file(&state);
    let mut bytes = fs::read(&cached).unwrap();
    // Skip the frame prefix, the input count and the first input's length.
    bytes[48 + 8 + 8] ^= 1;
    fs::write(&cached, bytes).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_reference(&dir, &inputs, 31);
    assert!(incremental(&dir, &inputs, &state));
}

#[test]
fn an_unrecognized_state_and_a_fifo_are_left_alone() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let inputs = [entry(&dir, "helper", 11), providers(&dir, 20)];
    assert!(!incremental(&dir, &inputs, &state));
    let cached = state_file(&state);
    let foreign = b"MTLINK\xff\0future state format";
    fs::write(&cached, foreign).unwrap();
    assert!(!incremental(&dir, &inputs, &state));
    assert_eq!(fs::read(&cached).unwrap(), foreign);

    let fifo = dir.0.join("fifo");
    ok(Command::new("mkfifo").arg(&fifo));
    assert!(!incremental(&dir, &inputs, &fifo));
    assert_reference(&dir, &inputs, 31);
}

fn state_file(dir: &Path) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_none())
        .unwrap()
}

fn entry(dir: &Temp, callee: &str, addend: u8) -> PathBuf {
    dir.assemble(
        "entry",
        &format!(
            ".globl _start\n_start: call {callee}\nadd ${addend},%eax\nmov %eax,%edi\nmov $60,%eax\nsyscall\n"
        ),
    )
}

fn llvm_entry(dir: &Temp, suffix: u64, addend: u8) -> PathBuf {
    dir.assemble(
        "entry",
        &format!(
            ".globl _start\n.hidden answer.llvm.{suffix}\n_start: call answer.llvm.{suffix}\nadd ${addend},%eax\nmov %eax,%edi\nmov $60,%eax\nsyscall\n"
        ),
    )
}

fn llvm_provider(dir: &Temp, name: &str, suffix: u64, result: u8) -> PathBuf {
    dir.assemble(
        name,
        &format!(
            ".section .text.answer.llvm.{suffix},\"ax\",@progbits\n.globl answer.llvm.{suffix}\n.hidden answer.llvm.{suffix}\nanswer.llvm.{suffix}: mov ${result},%eax\nret\n.section .gcc_except_table.answer.llvm.{suffix},\"a\",@progbits\n.byte 17\n"
        ),
    )
}

fn providers(dir: &Temp, result: u8) -> PathBuf {
    dir.assemble(
        "providers",
        &format!(
            ".globl helper, second\nhelper: mov ${result},%eax\nret\nsecond: mov $32,%eax\nret\n"
        ),
    )
}

fn incremental(dir: &Temp, inputs: &[PathBuf], state: &Path) -> bool {
    let output = ok(dir
        .link(inputs)
        .env("MITTS_LINK_TRACE", "1")
        .args(["--gc-sections", "--incremental-state"])
        .arg(state));
    assert!(output.stderr.is_empty());
    String::from_utf8_lossy(&output.stdout).contains("reused incremental layout")
}

fn assert_reference(dir: &Temp, inputs: &[PathBuf], expected: i32) {
    let full = dir.0.join("full");
    let produced = dir.0.join("a.out");
    ok(dir.link(inputs).args(["--gc-sections", "-o"]).arg(&full));
    assert_eq!(fs::read(&produced).unwrap(), fs::read(full).unwrap());
    assert_eq!(
        Command::new(produced).status().unwrap().code(),
        Some(expected)
    );
}

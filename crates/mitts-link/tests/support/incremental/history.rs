/*
 * Mitts Link — Differential tests for saved layout history
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::path::{Path, PathBuf};

use super::{assert_reference, incremental, ok, state_file, Temp};

#[test]
fn history_reuses_two_different_verified_layouts_and_replaces_the_oldest() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (padding, status, hit) in [
        (12, 31, false),
        (204, 42, false),
        (12, 33, true),
        (204, 47, true),
        (512, 51, false),
        (204, 53, true),
        (512, 56, true),
        (12, 57, false),
    ] {
        let input = code(&dir, padding, status);
        assert_eq!(with_history(&dir, &input, &state), hit, "padding {padding}");
        assert_reference(&dir, &[input], status);
    }
    assert_eq!(fs::read_dir(&state).unwrap().count(), 3); // Two layouts and one lock.
}

#[test]
fn history_never_reuses_an_unverified_second_slot() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    let other = code(&dir, 204, 42);
    assert!(!with_history(&dir, &other, &state));
    let second = state_file(&state).with_extension("previous");
    let mut bytes = fs::read(&second).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&second, bytes).unwrap();

    assert!(!with_history(&dir, &other, &state));
    assert_reference(&dir, &[other], 42);
    let first = code(&dir, 12, 31);
    assert!(with_history(&dir, &first, &state));
    assert_reference(&dir, &[first], 31);
}

#[test]
fn equal_input_lengths_still_try_the_second_proof_after_a_miss() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = |index| {
        dir.assemble(
            "offset",
            &format!(
                ".text\n.globl _start\n_start: movzbl payload{index}(%rip),%edi\n\
                 mov $60,%eax\nsyscall\n\
                 .section .rodata.first,\"a\"\n.globl payload0\npayload0: .byte 31\n\
                 .section .rodata.second,\"a\"\n.globl payload1\npayload1: .byte 42\n"
            ),
        )
    };
    let before = input(0);
    let size = fs::metadata(&before).unwrap().len();
    assert!(!with_history(&dir, &before, &state));
    let changed = input(1);
    assert_eq!(fs::metadata(&changed).unwrap().len(), size);
    assert!(!with_history(&dir, &changed, &state));
    assert!(with_history(&dir, &changed, &state));
    assert_reference(&dir, &[changed], 42);
}

#[test]
fn history_leaves_an_unrecognized_second_slot_alone() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    let primary = state_file(&state);
    let second = primary.with_extension("previous");
    fs::copy(&primary, &second).unwrap();
    let valid = fs::read(&second).unwrap();
    for (padding, unknown) in [(204, b"foreign data".as_slice()), (512, &valid[..8])] {
        fs::write(&second, unknown).unwrap();
        let other = code(&dir, padding, 42);
        assert!(!with_history(&dir, &other, &state));
        assert_reference(&dir, &[other], 42);
        assert_eq!(fs::read(&second).unwrap(), unknown);
    }
}

#[test]
fn turning_history_off_retires_the_unread_slot_on_the_next_successful_save() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
    let second = state_file(&state).with_extension("previous");
    assert!(second.is_file());

    let input = code(&dir, 12, 31);
    assert!(incremental(&dir, &[input], &state));
    assert!(second.exists());
    let input = code(&dir, 512, 53);
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    assert_reference(&dir, &[input], 53);
    assert!(!second.exists());
}

#[test]
fn turning_history_off_keeps_the_sole_layout_if_the_primary_is_unavailable() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    let input = code(&dir, 204, 42);
    assert!(!with_history(&dir, &input, &state));
    let primary = state_file(&state);
    let second = primary.with_extension("previous");
    let saved = fs::read(&second).unwrap();
    let foreign = b"MTLINK\xff\0";
    fs::write(&primary, foreign).unwrap();

    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    assert_reference(&dir, &[input], 42);
    assert_eq!(fs::read(primary).unwrap(), foreign);
    assert_eq!(fs::read(second).unwrap(), saved);
}

#[test]
fn the_next_reader_recovers_an_interrupted_history_retirement() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    let input = code(&dir, 204, 42);
    assert!(!with_history(&dir, &input, &state));
    let primary = state_file(&state);
    let second = primary.with_extension("previous");
    let recovery = primary.with_extension("previous-recovery");
    let original = fs::read(&second).unwrap();
    fs::rename(&second, &recovery).unwrap();

    assert!(with_history(&dir, &input, &state));
    assert_reference(&dir, &[input], 42);
    assert_eq!(fs::read(second).unwrap(), original);
    assert!(!recovery.exists());
}

#[test]
fn single_slot_lookup_recovers_the_primary_after_interrupted_retirement() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
    let primary = state_file(&state);
    let recovery = primary.with_extension("primary-recovery");
    let second = primary.with_extension("previous");
    fs::rename(&primary, &recovery).unwrap();

    let input = code(&dir, 12, 31);
    assert!(incremental(&dir, std::slice::from_ref(&input), &state));
    assert_reference(&dir, &[input], 31);
    assert!(primary.exists());
    assert!(!recovery.exists());
    assert!(second.exists());
}

#[test]
fn recovery_keeps_a_sole_previous_frame_when_the_default_link_fails() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
    let primary = state_file(&state);
    let previous = primary.with_extension("previous");
    let retirement = primary.with_extension("previous-recovery");
    let saved = fs::read(&previous).unwrap();
    fs::remove_file(&primary).unwrap();
    fs::rename(&previous, &retirement).unwrap();

    let invalid = dir.assemble("no_entry", ".text\nnop\n");
    let result = dir
        .link(&[invalid])
        .arg("--incremental-state")
        .arg(&state)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read(previous).unwrap(), saved);
    assert!(!retirement.exists());
}

#[test]
fn single_slot_mode_can_repair_a_frame_truncated_after_its_prefix() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = code(&dir, 12, 31);
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    let primary = state_file(&state);
    let bytes = fs::read(&primary).unwrap();
    for len in [8, 48] {
        fs::write(&primary, &bytes[..len]).unwrap();
        assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
        assert!(incremental(&dir, std::slice::from_ref(&input), &state));
    }
    assert_reference(&dir, &[input], 31);
}

#[cfg(unix)]
#[test]
fn a_reader_reclaims_an_abandoned_staging_reservation_and_preserves_foreign_links() {
    use std::os::unix::fs::symlink;
    use std::os::unix::fs::PermissionsExt;

    let dir = Temp::new();
    let state = dir.0.join("layout");
    let input = code(&dir, 12, 31);
    assert!(!with_history(&dir, &input, &state));
    let primary = state_file(&state);
    let marker = primary.with_extension("staging");
    let stage = primary.with_extension("stage-0-0123456789abcdef");
    let bytes = fs::read(&primary).unwrap();
    for len in [0, 3, bytes.len() / 2] {
        symlink(stage.file_name().unwrap(), &marker).unwrap();
        fs::copy(&primary, &stage).unwrap();
        fs::write(&stage, &bytes[..len]).unwrap();
        fs::set_permissions(&stage, fs::Permissions::from_mode(0o200)).unwrap();
        assert!(with_history(&dir, &input, &state));
        assert!(!stage.exists());
        assert!(!marker.exists());
    }

    let foreign = dir.0.join("foreign");
    fs::write(&foreign, b"unrelated file").unwrap();
    symlink("../foreign", &marker).unwrap();
    assert!(with_history(&dir, &input, &state));
    assert_eq!(fs::read_link(marker).unwrap(), Path::new("../foreign"));
    assert_eq!(fs::read(foreign).unwrap(), b"unrelated file");
}

#[cfg(unix)]
#[test]
fn recovery_distinguishes_before_and_after_publishing_the_new_primary() {
    use std::os::unix::fs::symlink;

    for committed in [false, true] {
        let dir = Temp::new();
        let state = dir.0.join("layout");
        assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
        assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
        let primary = state_file(&state);
        let previous = primary.with_extension("previous");
        let backup = primary.with_extension("previous-recovery");
        let stage = primary.with_extension("stage-0-0123456789abcdef");
        let marker = primary.with_extension("staging");
        symlink(stage.file_name().unwrap(), &marker).unwrap();
        fs::copy(&primary, &stage).unwrap();
        fs::rename(&previous, &backup).unwrap();
        if committed {
            fs::rename(&stage, &primary).unwrap();
        }

        let input = code(&dir, 12, 31);
        assert!(incremental(&dir, std::slice::from_ref(&input), &state));
        assert_reference(&dir, &[input], 31);
        assert_eq!(previous.exists(), !committed);
        assert!(!stage.exists());
        assert!(!marker.exists());
        assert!(!backup.exists());
    }
}

#[test]
fn single_slot_cleanup_waits_for_publication_if_a_foreign_recovery_file_blocks_saving() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
    assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
    let primary = state_file(&state);
    let second = primary.with_extension("previous");
    let recovery = primary.with_extension("previous-recovery");
    fs::write(&recovery, b"unrelated file").unwrap();

    let input = code(&dir, 512, 53);
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    assert!(second.exists());
    assert_reference(&dir, std::slice::from_ref(&input), 53);
    assert_eq!(fs::read(&recovery).unwrap(), b"unrelated file");
    fs::remove_file(recovery).unwrap();
    assert!(!incremental(&dir, std::slice::from_ref(&input), &state));
    assert!(incremental(&dir, &[input], &state));
    assert!(!second.exists());
}

#[test]
fn the_default_records_one_layout_and_history_respects_the_same_size_budget() {
    let dir = Temp::new();
    let state = dir.0.join("layout");
    for (padding, status) in [(12, 31), (204, 42)] {
        let input = code(&dir, padding, status);
        assert!(!incremental(&dir, &[input], &state));
    }
    let primary = state_file(&state);
    let second = primary.with_extension("previous");
    assert!(!second.exists());
    fs::OpenOptions::new()
        .write(true)
        .open(&primary)
        .unwrap()
        .set_len(128 * 1024 * 1024)
        .unwrap();

    let input = code(&dir, 512, 55);
    assert!(!with_history(&dir, &input, &state));
    assert!(with_history(&dir, &input, &state));
    assert_reference(&dir, &[input], 55);
    assert!(!second.exists());
}

#[test]
fn an_oversized_pair_does_not_block_a_new_layout_that_fits_alone() {
    for history in [false, true] {
        let dir = Temp::new();
        let state = dir.0.join("layout");
        assert!(!with_history(&dir, &code(&dir, 12, 31), &state));
        assert!(!with_history(&dir, &code(&dir, 204, 42), &state));
        let primary = state_file(&state);
        let second = primary.with_extension("previous");
        for path in [&primary, &second] {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(128 * 1024 * 1024)
                .unwrap();
        }

        let input = code(&dir, 512, 55);
        let invoke = || {
            if history {
                with_history(&dir, &input, &state)
            } else {
                incremental(&dir, std::slice::from_ref(&input), &state)
            }
        };
        assert!(!invoke());
        assert!(invoke());
        assert_reference(&dir, &[input], 55);
        assert!(!second.exists());
    }
}

fn with_history(dir: &Temp, input: &PathBuf, state: &Path) -> bool {
    let output = ok(dir
        .link(std::slice::from_ref(input))
        .args([
            "--gc-sections",
            "--incremental-history",
            "--incremental-state",
        ])
        .arg(state)
        .env("MITTS_LINK_TRACE", "1"));
    assert!(output.stderr.is_empty());
    String::from_utf8_lossy(&output.stdout).contains("reused incremental layout")
}

fn code(dir: &Temp, padding: usize, exit: i32) -> PathBuf {
    dir.assemble(
        "app",
        &format!(".text\n.globl _start\n_start:\n.fill {padding},1,0x90\nmov ${exit},%edi\nmov $60,%eax\nsyscall\n"),
    )
}

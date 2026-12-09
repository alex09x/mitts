/*
 * Mitts Link — Writer and recovery tests for saved layout slots
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::incremental::state_image;

const IMAGE_BYTES: usize = 2 * crate::image::EHDR;

#[test]
fn a_failed_publication_restores_the_retired_frame() {
    let directory = directory("rollback");
    let cache = Cache::open(&directory.join("state"), &directory.join("out"), true).unwrap();
    let retired = cache.path.with_extension("previous");
    let temporary = cache.path.with_extension("staged");
    let old = frame(7);
    crate::publish(&retired, &[&old], 0o600, false).unwrap();
    fs::write(&temporary, b"staged frame").unwrap();
    fs::write(&cache.path, b"another file occupies the destination").unwrap();

    let error = cache
        .replace_and_retire(&temporary, &cache.path, false, &retired)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&retired).unwrap(), old);
    assert_eq!(
        fs::read(&cache.path).unwrap(),
        b"another file occupies the destination"
    );
    assert!(!cache.recovery_path(&retired).exists());
    drop(cache);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_failed_single_slot_save_never_discards_the_only_saved_frame() {
    for damaged_primary in [false, true] {
        let directory = directory("sole-frame");
        let cache = Cache::open(&directory.join("state"), &directory.join("out"), false).unwrap();
        let previous = cache.path.with_extension("previous");
        let older = frame(7);
        let new = frame(11);
        crate::publish(&previous, &[&older], 0o600, false).unwrap();
        if damaged_primary {
            crate::publish(&cache.path, &[&new[..new.len() - 1]], 0o600, false).unwrap();
        }
        let blocked = cache.stage_marker();
        fs::write(&blocked, b"foreign file").unwrap();
        let (header, image) = new.split_at(new.len() - IMAGE_BYTES);

        cache.save(header, image);
        assert_eq!(cache.path.exists(), damaged_primary);
        assert_eq!(fs::read(&previous).unwrap(), older);
        assert_eq!(fs::read(blocked).unwrap(), b"foreign file");
        drop(cache);
        fs::remove_dir_all(directory).unwrap();
    }
}

fn directory(test: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("mitts-link-history-{test}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    path
}

fn frame(byte: u8) -> Vec<u8> {
    let image = [byte; IMAGE_BYTES];
    let mut frame = state_image::prefix(48, &image).to_vec();
    frame.extend_from_slice(&[0; 48]);
    let checksum = blake3::hash(&frame);
    frame.extend_from_slice(checksum.as_bytes());
    frame.extend_from_slice(&image);
    frame
}

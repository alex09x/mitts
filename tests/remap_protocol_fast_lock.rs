/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use mitts::adapter::rust::builder::compute_options_hash;
use mitts::adapter::rust::types::RustBuildOptions;
use std::path::{Path, PathBuf};

/// Signatures of these options in 0.3.3 and 0.6.9: what another version of Mitts has recorded
/// does not say that the build is up to date, though every option of the user is the same.
/// 0.6.10 took the word of 0.6.9, so a project got the fixes only after the next edit.
#[test]
fn the_record_of_another_version_is_not_taken() {
    let options = RustBuildOptions {
        native: true,
        cache_dir: Some(PathBuf::from("/workspace/cache")),
        ..Default::default()
    };
    let signature = compute_options_hash(
        &options,
        Path::new("/workspace/project/target"),
        Path::new("/workspace/project/Cargo.toml"),
    );
    for recorded in [
        "14dd7b2c51b5d08cf1a517ded78666979cdf157edf4a2eb001a8e4c3c45d896e",
        "9b8c7df1be775341c17446a5166670efb6083327249b689e6f6d2b8f9a352c31",
    ] {
        assert_ne!(signature, recorded);
    }
}

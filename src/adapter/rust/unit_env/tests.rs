/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{exe_suffix_in, path_with_cargo};
use std::path::Path;

#[test]
fn the_directory_of_cargo_does_not_change_the_order_of_path() {
    let root = std::env::temp_dir();
    let dirs = ["first", "shims", "last"].map(|dir| root.join(dir));
    let join = |dirs: &[std::path::PathBuf]| std::env::join_paths(dirs).unwrap();
    let cargo = dirs[1].join("cargo");
    assert_eq!(path_with_cargo(&cargo, join(&dirs)), None);
    let without = [dirs[0].clone(), dirs[2].clone()];
    let with = [&without[..], &dirs[1..2]].concat();
    assert_eq!(path_with_cargo(&cargo, join(&without)), Some(join(&with)));
    assert_eq!(path_with_cargo(Path::new("cargo"), join(&dirs)), None);
}

#[test]
fn the_suffix_comes_from_the_target_directory_not_the_checkout_path() {
    let host = std::env::consts::EXE_SUFFIX;
    assert_eq!(exe_suffix_in(Path::new("/w/app/target/debug")), host);
    assert_eq!(
        exe_suffix_in(Path::new("/w/app/target/x86_64-pc-windows-msvc/debug")),
        ".exe"
    );
    assert_eq!(
        exe_suffix_in(Path::new("/w/app/target/aarch64-unknown-linux-gnu/debug")),
        ""
    );
    // A checkout whose path looks like a triple changes nothing.
    assert_eq!(
        exe_suffix_in(Path::new("/home/u/rust-windows-tools/app/target/debug")),
        host
    );
    assert_eq!(
        exe_suffix_in(Path::new("/home/u/x86_64-pc-windows-msvc/app/target/debug")),
        host
    );
    assert_eq!(exe_suffix_in(Path::new("/w/my-unknown-app/debug")), host);
}

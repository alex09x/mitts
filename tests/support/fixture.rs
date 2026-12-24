/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The projects in `fixtures/`. Tests run at the same time, each in a process of its own. In one
//! target directory, a build or `clean` of one test took away the program that another was about
//! to run.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

thread_local! {
    static COPIES: RefCell<HashMap<String, TempDir>> = RefCell::default();
}

/// A copy of `fixtures/<name>` that belongs to the calling test. It is removed when the test
/// ends.
pub fn dir(name: &str) -> PathBuf {
    COPIES.with_borrow_mut(|copies| {
        let copy = copies.entry(name.to_string()).or_insert_with(|| {
            let copy = TempDir::new().unwrap();
            let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
            copy_sources(&original.join(name), &copy.path().join(name));
            copy
        });
        let dir = copy.path().join(name);
        // The system's temporary directory is behind a link on macOS.
        match cfg!(unix) {
            true => dir.canonicalize().unwrap(),
            false => dir,
        }
    })
}

fn copy_sources(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (path, copy) = (entry.path(), to.join(entry.file_name()));
        if !path.is_dir() {
            fs::copy(&path, &copy).unwrap();
        } else if entry.file_name() != "target" {
            copy_sources(&path, &copy);
        }
    }
}

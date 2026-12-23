/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Copies of whole directories, with the links in them.

use super::reflink_or_copy;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

/// Recursively copies or reflinks an entire directory tree from `src` to `dst`. A symbolic link
/// stays one and leads where it led.
pub fn reflink_or_copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !src.exists() {
        return Ok(());
    }
    fs::create_dir_all(dst)
        .with_context(|| format!("Failed to create destination dir: {:?}", dst))?;
    for entry in fs::read_dir(src).with_context(|| format!("Failed to read dir: {:?}", src))? {
        let entry = entry?;
        let entry_path = entry.path();
        let target_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            copy_link(&entry_path, &target_path)?;
        } else if file_type.is_dir() {
            reflink_or_copy_dir_recursive(&entry_path, &target_path)?;
        } else if file_type.is_file() {
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                entry
                    .metadata()
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            };
            #[cfg(not(unix))]
            let executable = false;
            reflink_or_copy(&entry_path, &target_path, executable)?;
        }
    }
    Ok(())
}

/// Makes `dst` a link to what the link `src` names.
pub fn copy_link(src: &Path, dst: &Path) -> Result<()> {
    let target = fs::read_link(src).with_context(|| format!("Failed to read link: {src:?}"))?;
    make_link(&target, src, dst)
}

#[cfg(unix)]
pub(crate) fn make_link(target: &Path, _was: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, dst).with_context(|| format!("Failed to link {dst:?}"))
}

/// Windows has one kind of link for files and one for directories, and needs a privilege for
/// either. Without it the files are copied: `was` is the link that led to them.
#[cfg(windows)]
pub(crate) fn make_link(target: &Path, was: &Path, dst: &Path) -> Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let is_dir = was.is_dir();
    let linked = match is_dir {
        true => symlink_dir(target, dst),
        false => symlink_file(target, dst),
    };
    match linked {
        Ok(()) => Ok(()),
        Err(_) if is_dir => reflink_or_copy_dir_recursive(was, dst),
        Err(_) if was.is_file() => reflink_or_copy(was, dst, false),
        Err(err) => Err(err).with_context(|| format!("Failed to link {dst:?}")),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn make_link(_target: &Path, was: &Path, dst: &Path) -> Result<()> {
    match was.is_dir() {
        true => reflink_or_copy_dir_recursive(was, dst),
        false => reflink_or_copy(was, dst, false),
    }
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::path::{Path, PathBuf};

fn manifest_matches_package(toml_path: &Path, name: &str, version: &str) -> bool {
    if !toml_path.is_file() {
        return false;
    }
    let Ok(toml) = super::super::manifest::CargoToml::from_file(toml_path) else {
        return false;
    };
    toml.package
        .as_ref()
        .is_some_and(|pkg| pkg.name == name && pkg.version.as_deref().unwrap_or("0.0.0") == version)
}

pub(super) fn find_in_git_checkouts(
    git_src: &Path,
    name: &str,
    version: &str,
    expected_hash: &str,
) -> Option<PathBuf> {
    if !git_src.is_dir() {
        return None;
    }
    for repo in std::fs::read_dir(git_src).ok()?.flatten() {
        let Ok(commits) = std::fs::read_dir(repo.path()) else {
            continue;
        };
        for commit in commits.flatten() {
            let commit_dir_name = commit.file_name();
            let commit_str = commit_dir_name.to_string_lossy();
            if commit_str.starts_with('.')
                || (!expected_hash.starts_with(commit_str.as_ref())
                    && !commit_str.starts_with(expected_hash))
            {
                continue;
            }
            let commit_path = commit.path();
            if !commit_path.is_dir() {
                continue;
            }
            if let Some(found) = find_package_in_checkout(&commit_path, name, version) {
                return Some(found);
            }
        }
    }
    None
}

/// Finds the package inside one checked-out commit anywhere in the tree, like Cargo's git
/// source (`ops::read_packages`): every directory is searched except hidden ones and a
/// `target` directory beside a manifest. zed's livekit dependency has `webrtc-sys-build` in
/// `webrtc-sys/build`, a package inside another package's directory. Shallower directories
/// are searched first, so the package nearest the root wins.
pub(crate) fn find_package_in_checkout(
    commit_path: &Path,
    name: &str,
    version: &str,
) -> Option<PathBuf> {
    search_checkout(commit_path, |m| manifest_matches_package(m, name, version))
}

pub(crate) fn search_checkout(
    commit_path: &Path,
    matches: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut queue = std::collections::VecDeque::from([commit_path.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        let has_manifest = dir.join("Cargo.toml").is_file();
        if has_manifest && matches(&dir.join("Cargo.toml")) {
            return Some(dir);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                !n.starts_with('.') && !(n == "target" && has_manifest)
            })
            .map(|e| e.path())
            .collect();
        subdirs.sort();
        queue.extend(subdirs);
    }
    None
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Import a pinned commit from Cargo's local object database. Neither the working
//! files nor the index of that checkout are inputs to a Mitts build (#455).

use super::{run_git_as, GitSource};
use crate::adapter::rust::git_checkout::Checkout;
use crate::core::owned_dir::is_directory;
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::{Component, Path};

fn local(checkout: &Checkout, dir: &Path, args: &[&str]) -> Result<String> {
    run_git_as(Some(dir), args, |cmd| {
        checkout.prepare(cmd);
        cmd.env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1");
    })
}

fn full_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn materialize(checkout: &Checkout, src: &GitSource, to: &Path) -> Result<bool> {
    let Some(home) = crate::core::SourceStore::active_cargo_home() else {
        return Ok(false);
    };
    let Ok(repos) = fs::read_dir(home.join("git/checkouts")) else {
        return Ok(false);
    };
    if !full_id(&src.precise) {
        return Ok(false);
    }
    // The directory suffix is only a hint. In particular it does not identify
    // the package, a matching revision or the current HEAD of the worktree.
    for repo in repos.flatten() {
        let from = repo.path().join(src.short_rev());
        if !is_directory(&repo.path())
            || !is_directory(&from)
            || !from.join(".cargo-ok").is_file()
            || !from.join(".git").exists()
        {
            continue;
        }
        let commit = format!("{}^{{commit}}", src.precise);
        if local(checkout, &from, &["cat-file", "-e", &commit]).is_err() {
            continue;
        }
        write_tree(checkout, &from, to, &src.precise)
            .with_context(|| format!("reading locked Git commit {} from Cargo", src.precise))?;
        return Ok(true);
    }
    Ok(false)
}

fn write_tree(checkout: &Checkout, from: &Path, to: &Path, id: &str) -> Result<()> {
    ensure!(
        full_id(id) && from.join(".git").exists(),
        "missing local Git source for {id}"
    );
    fs::create_dir_all(to)?;
    local(checkout, to, &["init", "--quiet"])?;
    // Fetch just the commit and its tree. Copying Cargo's index would include
    // staged edits. Hard-linking its packs would change their ctime.
    let from_path = from.canonicalize()?;
    let url = url::Url::from_directory_path(&from_path)
        .map_err(|_| anyhow::anyhow!("invalid local Git checkout path"))?;
    local(
        checkout,
        to,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--depth=1",
            "--no-recurse-submodules",
            "--",
            url.as_str(),
            id,
        ],
    )?;
    local(
        checkout,
        to,
        &[
            "checkout",
            "--quiet",
            "--detach",
            "--no-recurse-submodules",
            id,
        ],
    )?;
    if to.join(".gitmodules").is_file() {
        // Read the gitlinks from our clean index, never the URLs or revisions
        // that may have been edited in the borrowed worktree.
        let files = local(checkout, to, &["ls-files", "--stage", "-z"])?;
        for entry in files.split('\0').filter_map(|s| s.strip_prefix("160000 ")) {
            let (oid, name) = entry.split_once(" 0\t").context("invalid gitlink")?;
            let rel = Path::new(name);
            ensure!(
                !rel.as_os_str().is_empty()
                    && rel.components().all(|c| matches!(c, Component::Normal(_))),
                "invalid submodule path"
            );
            let sub = from.join(rel);
            ensure!(
                sub.canonicalize()?.starts_with(&from_path),
                "submodule outside checkout"
            );
            write_tree(checkout, &sub, &to.join(rel), oid)?;
        }
    }
    Ok(())
}

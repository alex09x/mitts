/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts install --git`: the package in a clone of its own.

use super::{package_of, InstallArgs, Scratch, Source};
use crate::adapter::rust::git_checkout::{self, Checkout};
use crate::adapter::rust::git_source::{GitReference, GitSource};
use anyhow::{bail, Context, Result};
use std::process::Command;

pub(super) fn locate(args: &InstallArgs, url: &str, wanted_name: &str) -> Result<Source> {
    if args.offline || args.frozen {
        bail!("cannot install from git `{url}` with --offline: it would need the network");
    }
    let temp = Scratch::new("git")?;
    let checkout = temp.0.join("repo");
    let files = Checkout::new(temp.0.join("template"), false)?;
    // Unlike the clone of a dependency, this one may ask for a password.
    let git = || Command::new(std::env::var("MITTS_GIT").unwrap_or_else(|_| "git".into()));
    let mut clone = git();
    git_checkout::without_hooks(&mut clone);
    files.prepare(&mut clone);
    clone.args(["clone", "--quiet", "--no-checkout", url]);
    if !clone.arg(&checkout).status().is_ok_and(|s| s.success()) {
        bail!("failed to clone `{url}`");
    }
    // A branch and a tag may have the same name, and `main~1` is the name of none.
    let named = |kind: &str, name: &str, prefix: &str| {
        let full = format!("{prefix}/{name}");
        files
            .run(Some(&checkout), &["show-ref", "--verify", "--quiet", &full])
            .map(|_| full)
            .with_context(|| format!("no {kind} `{name}` in `{url}`"))
    };
    // As Cargo, the first of these.
    let (reference, rev) = match (&args.branch, &args.tag, &args.rev) {
        // The clone has a reference of its own with this name.
        (Some(branch), _, _) if branch == "HEAD" => bail!("no branch `HEAD` in `{url}`"),
        (Some(branch), _, _) => (
            GitReference::Branch(branch.clone()),
            named("branch", branch, "refs/remotes/origin")?,
        ),
        (_, Some(tag), _) => (
            GitReference::Tag(tag.clone()),
            named("tag", tag, "refs/tags")?,
        ),
        (_, _, Some(rev)) => (GitReference::Rev(rev.clone()), rev.clone()),
        _ => (GitReference::Default, "HEAD".to_string()),
    };
    files
        .write_files(&checkout, &rev, url)
        .with_context(|| format!("failed to check out `{rev}` in `{url}`"))?;
    let head = git()
        .args(["rev-parse", "HEAD"])
        .current_dir(&checkout)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let (dir, name, version) = package_of(&checkout, Some(wanted_name))?;
    let git = GitSource {
        url: url.to_string(),
        reference,
        precise: head,
    };
    Ok(Source {
        source_id: git.lock_source(),
        dir,
        name,
        version,
        temp: Some(temp),
    })
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files of a commit of somebody else's repository, as Cargo writes them.
//!
//! Cargo runs neither the filter programs that the user has configured for their own repositories
//! nor their hooks. A file in Git LFS is there as the text that stands for it, so that nothing is
//! downloaded, and a missing object fails no build (issue 442). The system git, which Mitts uses,
//! does run them unless it is told otherwise. Line endings go by `.gitattributes` in both.

use super::git_progress::{self, GitStep};
use super::git_source::run_git_as;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Goes before the attributes in the repository itself.
const NO_FILTERS: &str = "* -filter\n";

pub(crate) struct Checkout {
    /// What git copies into each repository that it creates, those of submodules too.
    template: PathBuf,
}

impl Checkout {
    /// `template` is a directory for the time of the checkout.
    pub fn new(template: PathBuf) -> Result<Self> {
        // Git looks for it from the directory that it runs in.
        let template = std::path::absolute(template)?;
        let info = template.join("info");
        fs::create_dir_all(&info)
            .and_then(|()| fs::write(info.join("attributes"), NO_FILTERS))
            .with_context(|| format!("writing {}", info.display()))?;
        Ok(Self { template })
    }

    /// For a git command without its arguments: one that creates a repository or writes files.
    pub fn prepare(&self, git: &mut Command) {
        // There are no hooks.
        let hooks = self.template.join("hooks");
        git.arg("-c")
            .arg(format!("core.hooksPath={}", hooks.display()))
            .env("GIT_TEMPLATE_DIR", &self.template);
    }

    pub fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String> {
        run_git_as(dir, args, |git| self.prepare(git))
    }

    /// Writes the files of the commit `rev` and of its submodules into `repository`, a clone of
    /// `url` without files that was made with [`Self::prepare`].
    pub fn write_files(&self, repository: &Path, rev: &str, url: &str) -> Result<()> {
        self.run(Some(repository), &["checkout", "--quiet", rev])?;
        if repository.join(".gitmodules").is_file() {
            let _step = git_progress::begin(GitStep::Submodules(url.to_string()));
            let update = ["submodule", "update", "--init", "--recursive", "--quiet"];
            self.run(Some(repository), &update)
                .with_context(|| format!("submodules of {url}"))?;
        }
        Ok(())
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.template);
    }
}

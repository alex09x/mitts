/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{git_command, git_progress, run_git, GitReference, GitSource, GitStep};
use crate::adapter::rust::git_checkout::{self, Checkout};
use crate::core::cache_root::{self, GIT_DIR};
use crate::core::lock::FileLock;
use crate::core::owned_dir::numbered;
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The git half of a cache root: mirrors and checkouts under `<cache root>/git/`.
#[derive(Debug, Clone)]
pub struct GitSourceStore {
    root: PathBuf,
}

impl GitSourceStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// `<default cache root>/git` (see [`crate::core::cache_root`] for the precedence).
    pub fn default_root() -> PathBuf {
        cache_root::default_root().join(GIT_DIR)
    }

    /// The git store of the cache root a source store belongs to: `<root>/sources` → `<root>/git`.
    pub fn beside_sources(sources_root: &Path) -> Self {
        let root = sources_root
            .parent()
            .map(|p| p.join(GIT_DIR))
            .unwrap_or_else(Self::default_root);
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn checkouts_dir(&self) -> PathBuf {
        self.root.join("checkouts")
    }

    fn db_dir(&self, src: &GitSource) -> PathBuf {
        self.root.join("db").join(src.repo_dir_name())
    }

    /// `checkouts/<repo>-<digest>/<rev7>`: the directory a complete checkout lives in.
    pub fn checkout_dir(&self, src: &GitSource) -> PathBuf {
        self.checkouts_dir()
            .join(src.repo_dir_name())
            .join(src.short_rev())
    }

    pub fn has_checkout(&self, src: &GitSource) -> bool {
        git_checkout::is_finished(&self.checkout_dir(src))
    }

    /// Resolves an abbreviated or symbolic `rev` by fetching every ref into the mirror and
    /// asking git; a remote cannot answer `ls-remote` for a partial SHA.
    pub fn resolve_rev(&self, url: &str, rev: &str) -> Result<String> {
        let probe = GitSource {
            url: url.to_string(),
            reference: GitReference::Rev(rev.to_string()),
            precise: rev.to_string(),
        };
        let db = self.db_dir(&probe);
        let locks = self.root.join(".locks");
        fs::create_dir_all(&locks)?;
        let _lock = FileLock::acquire_exclusive_timeout(
            &locks.join(format!("{}.lock", probe.repo_dir_name())),
            Duration::from_secs(1800),
        )?;
        if !db.join("HEAD").is_file() {
            fs::create_dir_all(&db)?;
            run_git(None, &["init", "--quiet", "--bare", &db.to_string_lossy()])?;
        }
        let _step = git_progress::begin(GitStep::Repository(url.to_string()));
        run_git(
            Some(&db),
            &[
                "fetch",
                "--quiet",
                "--tags",
                url,
                "+refs/heads/*:refs/remotes/origin/*",
            ],
        )
        .with_context(|| format!("git dependency {url}: fetching to resolve rev {rev}"))?;
        let sha = run_git(
            Some(&db),
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        )
        .with_context(|| format!("git dependency {url}: rev {rev} not found"))?;
        Ok(sha.trim().to_string())
    }

    /// Returns the checkout of the locked commit, cloning or fetching it first unless `offline`.
    pub fn ensure_checkout(&self, src: &GitSource, offline: bool) -> Result<PathBuf> {
        let dest = self.checkout_dir(src);
        if git_checkout::is_finished(&dest) {
            return Ok(dest);
        }
        let locks = self.root.join(".locks");
        fs::create_dir_all(&locks)?;
        let lock_path = locks.join(format!("{}.lock", src.repo_dir_name()));
        let _lock = FileLock::acquire_exclusive_timeout(&lock_path, Duration::from_secs(1800))
            .with_context(|| format!("waiting for another Mitts fetching {}", src.url))?;
        if git_checkout::is_finished(&dest) {
            return Ok(dest);
        }

        let parent = dest.parent().expect("checkout dir has a parent");
        fs::create_dir_all(parent)?;
        let own = format!("{}-{}", src.short_rev(), std::process::id());
        let staging = parent.join(format!(".staging-{own}"));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        let template = parent.join(format!(".template-{own}"));
        let checkout = Checkout::new(template, offline)?;
        let written = self.write_new(src, &checkout, &staging, offline);
        let written = written.and_then(|()| Ok(git_checkout::finish(&staging)?));
        if written.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        written?;
        // One of an older version stays until the new one is complete.
        let free = |n: &usize| !parent.join(numbered(&format!(".old-{own}"), *n)).exists();
        let old = numbered(&format!(".old-{own}"), (0..).find(free).unwrap_or(0));
        let old = parent.join(old);
        let had_old = fs::rename(&dest, &old).is_ok();
        let published = fs::rename(&staging, &dest);
        if published.is_err() {
            let _ = fs::remove_dir_all(&staging);
            if had_old {
                let _ = fs::rename(&old, &dest);
            }
        }
        published.with_context(|| format!("publishing checkout {dest:?}"))?;
        if had_old {
            let _ = fs::remove_dir_all(&old);
        }
        Ok(dest)
    }

    /// Writes the locked commit into the directory `to`.
    fn write_new(
        &self,
        src: &GitSource,
        checkout: &Checkout,
        to: &Path,
        offline: bool,
    ) -> Result<()> {
        let db = self.db_dir(src);
        if !db_has_commit(&db, &src.precise) {
            match super::cargo_checkout::materialize(checkout, src, to) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(err) if offline => return Err(err.context("offline mode was requested")),
                Err(err) => {
                    // A partial Cargo checkout may lack a submodule. In online mode,
                    // fall back to the original repository in a clean staging tree.
                    if to.exists() {
                        fs::remove_dir_all(to)?;
                    }
                    if crate::core::verbosity::level() > 0 {
                        eprintln!("[mitts] local Git import failed: {err:#}");
                    }
                }
            }
            if offline {
                bail!(
                    "git dependency {} at commit {} is not available locally and offline mode was requested",
                    src.url,
                    src.precise
                );
            }
            fetch_into_db(src, &db)?;
        }
        let (from, into) = (db.to_string_lossy(), to.to_string_lossy());
        checkout.run(None, &["clone", "--quiet", "--no-checkout", &from, &into])?;
        checkout.write_files(to, &src.precise, &src.url)
    }
}

fn db_has_commit(db: &Path, rev: &str) -> bool {
    db.join("HEAD").is_file()
        && git_command(Some(db))
            .args(["cat-file", "-e", &format!("{rev}^{{commit}}")])
            .output()
            .is_ok_and(|o| o.status.success())
}

/// Brings the locked commit into the bare mirror: the exact commit when the server allows it
/// (GitHub, GitLab, modern git), else the named tag or branch, else everything.
fn fetch_into_db(src: &GitSource, db: &Path) -> Result<()> {
    if !db.join("HEAD").is_file() {
        fs::create_dir_all(db)?;
        run_git(None, &["init", "--quiet", "--bare", &db.to_string_lossy()])?;
    }
    let _step = git_progress::begin(GitStep::Repository(src.url.clone()));
    let mut last_err = None;
    let mut attempt = |refspec: &str| -> bool {
        match run_git(Some(db), &["fetch", "--quiet", &src.url, refspec]) {
            Ok(_) => {}
            Err(e) => last_err = Some(e),
        }
        db_has_commit(db, &src.precise)
    };
    if attempt(&src.precise) {
        return Ok(());
    }
    let named = match &src.reference {
        GitReference::Tag(t) => Some(format!("+refs/tags/{t}:refs/tags/{t}")),
        GitReference::Branch(b) => Some(format!("+refs/heads/{b}:refs/remotes/origin/{b}")),
        GitReference::Rev(_) | GitReference::Default => None,
    };
    if let Some(spec) = named {
        if attempt(&spec) {
            return Ok(());
        }
    }
    let everything = run_git(
        Some(db),
        &[
            "fetch",
            "--quiet",
            "--tags",
            &src.url,
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    if db_has_commit(db, &src.precise) {
        return Ok(());
    }
    let detail = everything
        .err()
        .or(last_err)
        .map(|e| format!(": {e:#}"))
        .unwrap_or_default();
    bail!(
        "git dependency {}: commit {} could not be fetched{}",
        src.url,
        src.precise,
        detail
    )
}

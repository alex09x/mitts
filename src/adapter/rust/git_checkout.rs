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
use crate::core::source_store::MITTS_OK_MARKER;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Goes before the attributes in the repository itself.
const NO_FILTERS: &str = "* -filter\n";
/// The events in the commands that Mitts runs. The user's hooks for them are in `core.hooksPath`
/// or, with a recent git, in the configuration.
const EVENTS: [&str; 4] = [
    "post-checkout",
    "post-index-change",
    "pre-auto-gc",
    "reference-transaction",
];

/// What the marker of a finished checkout says. Mitts before 0.6.13, which ran the filters, wrote
/// nothing into it.
const FINISHED: &str = "ok\n";

/// Switches the user's hooks off in `git`, a command without its arguments.
pub(crate) fn without_hooks(git: &mut Command) {
    git.args(["-c", "core.hooksPath=/dev/null"]);
    for event in EVENTS {
        git.arg("-c").arg(format!("hook.{event}.enabled=false"));
    }
}

pub(crate) struct Checkout {
    /// What git copies into each repository that it creates, those of submodules too.
    template: PathBuf,
    offline: bool,
}

impl Checkout {
    /// `template` is a directory for the time of the checkout.
    pub fn new(template: PathBuf, offline: bool) -> Result<Self> {
        // Git looks for it from the directory that it runs in.
        let template = std::path::absolute(template)?;
        let info = template.join("info");
        fs::create_dir_all(&info)
            .and_then(|()| fs::write(info.join("attributes"), NO_FILTERS))
            .with_context(|| format!("writing {}", info.display()))?;
        Ok(Self { template, offline })
    }

    /// For a git command that creates a repository.
    pub fn prepare(&self, git: &mut Command) {
        git.env("GIT_TEMPLATE_DIR", &self.template);
    }

    pub fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String> {
        run_git_as(dir, args, |git| self.prepare(git))
    }

    /// Writes the files of the commit `rev` and of its submodules into `repository`, a clone
    /// without files that was made with [`Self::prepare`]. `url` is where it comes from.
    pub fn write_files(&self, repository: &Path, rev: &str, url: &str) -> Result<()> {
        self.run(Some(repository), &["checkout", "--quiet", rev])?;
        if repository.join(".gitmodules").is_file() {
            let _step = git_progress::begin(GitStep::Submodules(url.to_string()));
            self.write_submodules(repository, url)
                .with_context(|| format!("submodules of {url}"))?;
        }
        Ok(())
    }

    /// A relative URL of a submodule goes from that of `origin`, which is the local mirror.
    fn write_submodules(&self, repository: &Path, url: &str) -> Result<()> {
        let origin = self.run(Some(repository), &["remote", "get-url", "origin"])?;
        let (base, login) = without_login(url);
        self.run(Some(repository), &["remote", "set-url", "origin", &base])?;
        let update = ["submodule", "update", "--init", "--recursive", "--quiet"];
        run_git_as(Some(repository), &update, |git| {
            self.prepare(git);
            if self.offline {
                // Git stops before it asks anybody.
                git.env("GIT_ALLOW_PROTOCOL", "");
            }
            if let Some((name, value)) = login {
                add_setting(git, &name, &value);
            }
        })
        .with_context(|| match self.offline {
            true => "a new checkout has to fetch them, and offline mode was requested",
            false => "fetching them",
        })?;
        let origin = ["remote", "set-url", "origin", origin.trim_end()];
        self.run(Some(repository), &origin).map(drop)
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.template);
    }
}

/// `url` as it may stand in the configuration of a checkout, and the setting with which git adds
/// the name and password again when it asks the same server.
fn without_login(url: &str) -> (String, Option<(String, String)>) {
    let parts = url.split_once("://").and_then(|(scheme, rest)| {
        let (server, path) = rest.split_at(rest.find('/')?);
        let (_, host) = server.rsplit_once('@')?;
        ["http", "https"]
            .contains(&scheme)
            .then_some((scheme, server, host, path))
    });
    let Some((scheme, server, host, path)) = parts else {
        return (url.to_string(), None);
    };
    let name = format!("url.{scheme}://{server}/.insteadOf");
    let setting = (name, format!("{scheme}://{host}/"));
    (format!("{scheme}://{host}{path}"), Some(setting))
}

/// Not as an argument, which everybody on the machine can read.
fn add_setting(git: &mut Command, name: &str, value: &str) {
    let count = std::env::var("GIT_CONFIG_COUNT").ok();
    let count: usize = count.and_then(|count| count.parse().ok()).unwrap_or(0);
    git.env("GIT_CONFIG_COUNT", (count + 1).to_string())
        .env(format!("GIT_CONFIG_KEY_{count}"), name)
        .env(format!("GIT_CONFIG_VALUE_{count}"), value);
}

/// Says that `checkout` has all its files.
pub(super) fn finish(checkout: &Path) -> std::io::Result<()> {
    fs::write(checkout.join(MITTS_OK_MARKER), FINISHED)
}

/// Whether `checkout` has all its files, and no filter has changed them.
pub(super) fn is_finished(checkout: &Path) -> bool {
    checkout.join(MITTS_OK_MARKER).is_file() && !may_be_filtered(checkout)
}

/// Whether Mitts before 0.6.13 has written the files of `checkout`. Which filters the user had
/// then, nobody knows.
pub(super) fn may_be_filtered(checkout: &Path) -> bool {
    fs::read(checkout.join(MITTS_OK_MARKER)).is_ok_and(|text| text.is_empty())
}

/// The checkout policy is an input to Git crates and their build scripts.
pub(super) fn key_mark(id: &str) -> Option<&'static str> {
    let source = super::features::parse_package_id_source(id)?;
    // Earlier releases could build from mutable Cargo worktrees, including a
    // nested package whose own directory had no marker. Retire those entries.
    source.starts_with("git+").then_some("files:pinned-tree-v2")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_stays_out_of_the_url() {
        let with = "https://me:s=cret@example.com:8443/org/repo";
        let name = "url.https://me:s=cret@example.com:8443/.insteadOf".to_string();
        let setting = (name, "https://example.com:8443/".to_string());
        let without = "https://example.com:8443/org/repo".to_string();
        assert_eq!(without_login(with), (without, Some(setting)));
        for url in [
            "https://example.com/org/a@b",
            "ssh://git@example.com/org/repo",
            "git@example.com:org/repo",
            "file:///home/me@work/repo",
        ] {
            assert_eq!(without_login(url), (url.to_string(), None));
        }
    }

    /// Another process with the same number was stopped and has left it.
    #[test]
    fn a_directory_that_is_there_already_is_not_removed() {
        use crate::adapter::rust::git_source::{GitReference, GitSource, GitSourceStore};
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("repository");
        fs::create_dir(&repository).unwrap();
        fs::write(repository.join("file"), "text").unwrap();
        let git = |args: &[&str]| {
            let author = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            run_git_as(Some(&repository), &[&author[..], args].concat(), |_| {}).unwrap()
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "one"]);
        let source = GitSource {
            url: repository.display().to_string(),
            reference: GitReference::Default,
            precise: git(&["rev-parse", "HEAD"]).trim().to_string(),
        };
        let store = GitSourceStore::new(temp.path().join("git"));
        let dest = store.checkout_dir(&source);
        let name = format!(".old-{}-{}", source.short_rev(), std::process::id());
        let keep = dest.with_file_name(name).join("keep");
        fs::create_dir_all(keep.parent().unwrap()).unwrap();
        fs::write(&keep, "").unwrap();
        for _ in 0..2 {
            store.ensure_checkout(&source, false).unwrap();
            assert!(is_finished(&dest) && dest.join("file").is_file() && keep.is_file());
            let entries = fs::read_dir(dest.parent().unwrap()).unwrap().count();
            assert_eq!(entries, 2);
            // As an older version has left it.
            fs::write(dest.join(MITTS_OK_MARKER), "").unwrap();
        }
    }
}

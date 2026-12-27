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
use anyhow::{ensure, Context, Result};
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
        switch_filters_off(&template)?;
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
            true => "they are not all in the cache, and offline mode was requested",
            false => "fetching them",
        })?;
        let origin = ["remote", "set-url", "origin", origin.trim_end()];
        self.run(Some(repository), &origin).map(drop)
    }

    /// Writes the files of `repository` and of its submodules again. Everything is there.
    pub fn write_again(&self, repository: &Path) -> Result<()> {
        // Never looks for a repository in the directories above.
        let git_dir = repository.join(".git");
        ensure!(git_dir.exists(), "{} is missing", git_dir.display());
        let of = [("--git-dir=", &*git_dir), ("--work-tree=", repository)];
        let [git_dir, work_tree] = of.map(|(option, dir)| format!("{option}{}", dir.display()));
        let find = [&*git_dir, "rev-parse", "--absolute-git-dir"];
        let real_dir = PathBuf::from(self.run(None, &find)?.trim_end());
        switch_filters_off(&real_dir)?;
        // It says that the files are as they should be.
        fs::remove_file(real_dir.join("index"))?;
        let write = ["read-tree", "--reset", "-u", "--no-recurse-submodules"];
        self.run(
            None,
            &[&[&*git_dir, &*work_tree][..], &write, &["HEAD"]].concat(),
        )?;
        for path in self.submodules(repository)? {
            let submodule = repository.join(path);
            if submodule.join(".git").exists() {
                self.write_again(&submodule)?;
            }
        }
        Ok(())
    }

    fn submodules(&self, repository: &Path) -> Result<Vec<String>> {
        let file = repository.join(".gitmodules");
        if !file.is_file() {
            return Ok(Vec::new());
        }
        let file = file.display().to_string();
        let paths = [
            "config",
            "-z",
            "-f",
            &file,
            "--get-regexp",
            r"^submodule\..*\.path$",
        ];
        // Git fails if there are none.
        let found = self.run(None, &paths).unwrap_or_default();
        let path = |line: &str| line.split_once('\n').map(|(_, path)| path.to_string());
        Ok(found.split('\0').filter_map(path).collect())
    }
}

/// In the repository `git_dir`, or in a template for repositories.
fn switch_filters_off(git_dir: &Path) -> Result<()> {
    let info = git_dir.join("info");
    fs::create_dir_all(&info)
        .and_then(|()| fs::write(info.join("attributes"), NO_FILTERS))
        .with_context(|| format!("writing {}", info.display()))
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

/// What the keys of the package `id` have if it comes from a Git repository: an older version of
/// Mitts may have compiled what a filter made of its files.
pub(super) fn key_mark(id: &str) -> Option<&'static str> {
    let source = super::features::parse_package_id_source(id)?;
    source.starts_with("git+").then_some("files:as-committed")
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

    #[test]
    fn a_checkout_is_written_again_without_filters_and_without_its_origin() {
        let temp = tempfile::tempdir().unwrap();
        let git = |dir: &str, args: &[&str]| {
            let own = [
                "user.name=t",
                "user.email=t@e",
                "protocol.file.allow=always",
            ];
            let own = own.iter().flat_map(|setting| ["-c", setting]);
            let filter = ["-c", "filter.up.smudge=tr a-z A-Z"];
            let args: Vec<&str> = own.chain(filter).chain(args.iter().copied()).collect();
            run_git_as(Some(&temp.path().join(dir)), &args, |_| {}).unwrap();
        };
        let attributes = "*.up filter=up\n";
        for dir in ["inner", "outer"] {
            fs::create_dir(temp.path().join(dir)).unwrap();
            fs::write(temp.path().join(dir).join("a.up"), "small\n").unwrap();
            fs::write(temp.path().join(dir).join(".gitattributes"), attributes).unwrap();
            git(dir, &["init", "-q"]);
            if dir == "outer" {
                git(
                    dir,
                    &["submodule", "add", "-q", "../inner", "sub dir/inner"],
                );
            }
            git(dir, &["add", "."]);
            git(dir, &["commit", "-q", "-m", "one"]);
        }
        git("", &["clone", "-q", "--recursive", "outer", "checkout"]);
        fs::remove_dir_all(temp.path().join("inner")).unwrap();
        fs::remove_dir_all(temp.path().join("outer")).unwrap();
        let checkout = temp.path().join("checkout");
        let files = ["a.up", "sub dir/inner/a.up"].map(|file| checkout.join(file));
        let text = || {
            files
                .each_ref()
                .map(|file| fs::read_to_string(file).unwrap())
        };
        assert_eq!(text(), ["SMALL\n"; 2]);
        let writer = Checkout::new(temp.path().join("template"), true).unwrap();
        writer.write_again(&checkout).unwrap();
        assert_eq!(text(), ["small\n"; 2]);
        // The repository above is somebody else's.
        let inside = checkout.join("directory");
        fs::create_dir(&inside).unwrap();
        assert!(writer.write_again(&inside).is_err());
    }
}

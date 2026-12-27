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
use crate::core::cache_root::GIT_DIR;
use crate::core::owned_dir::is_directory;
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

/// What the marker of a finished checkout says. Mitts before 0.6.13 ran the filters and wrote
/// nothing into it.
const NO_FILTER_NAMED: &str = "ok\n";
/// The repository names filters for some files, which have not run.
const NOT_FILTERED: &str = "not filtered\n";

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
            if let Some((name, value)) = login {
                add_setting(git, &name, &value);
            }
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
    let text = match names_filters(checkout) {
        true => NOT_FILTERED,
        false => NO_FILTER_NAMED,
    };
    fs::write(checkout.join(MITTS_OK_MARKER), text)
}

/// Whether `checkout` has all its files, and no filter has changed them.
pub(super) fn is_finished(checkout: &Path) -> bool {
    checkout.join(MITTS_OK_MARKER).is_file() && !is_filtered(checkout)
}

/// Whether Mitts before 0.6.13 has written the files of `checkout`, and filters may have changed
/// some.
pub(super) fn is_filtered(checkout: &Path) -> bool {
    let marker = checkout.join(MITTS_OK_MARKER);
    if !fs::read(&marker).is_ok_and(|text| text.is_empty()) {
        return false;
    }
    let is_filtered = names_filters(checkout);
    if !is_filtered {
        let _ = fs::write(marker, NO_FILTER_NAMED);
    }
    is_filtered
}

/// Whether a `.gitattributes` file in `dir` or below names a filter.
fn names_filters(dir: &Path) -> bool {
    let attributes = fs::read(dir.join(".gitattributes")).unwrap_or_default();
    let attributes = String::from_utf8_lossy(&attributes);
    let mut words = attributes.split_ascii_whitespace();
    words.any(|word| word.starts_with("filter="))
        || fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name() != ".git")
            .map(|entry| entry.path())
            .any(|path| is_directory(&path) && names_filters(&path))
}

/// The checkout of a Git dependency, `<cache>/git/checkouts/<repository>/<revision>`, that
/// `package_dir` is or lies in.
pub(crate) fn of_package(package_dir: &Path) -> Option<&Path> {
    let is_checkout = |dir: &Path| {
        let mut above = dir.ancestors().skip(2);
        let mut is_named = |name| above.next().and_then(Path::file_name) == Some(name);
        is_named("checkouts".as_ref())
            && is_named(GIT_DIR.as_ref())
            && dir.join(MITTS_OK_MARKER).is_file()
    };
    package_dir.ancestors().find(|dir| is_checkout(dir))
}

/// What goes into the keys of `package_dir` if filters would have changed files of the
/// repository: Mitts before 0.6.13 may have compiled what they made.
pub(crate) fn key_input(package_dir: &Path) -> Option<(String, String)> {
    let text = fs::read_to_string(of_package(package_dir)?.join(MITTS_OK_MARKER)).ok()?;
    (text == NOT_FILTERED).then(|| ("git_files".to_string(), text.trim_end().to_string()))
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
    fn a_checkout_of_an_older_version_is_good_without_filters() {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("git/checkouts/repo-1/abcdef0");
        let package = checkout.join("crates/one");
        fs::create_dir_all(&package).unwrap();
        assert!(!is_finished(&checkout));
        assert_eq!(of_package(&package), None);
        let marker = checkout.join(MITTS_OK_MARKER);
        fs::write(&marker, "").unwrap();
        fs::write(checkout.join(".gitattributes"), "*.rs text\n").unwrap();
        assert!(is_finished(&checkout) && key_input(&package).is_none());
        assert_eq!(fs::read_to_string(&marker).unwrap(), NO_FILTER_NAMED);
        assert_eq!(of_package(&package), Some(&*checkout));

        fs::write(&marker, "").unwrap();
        let attributes = "# large\n*.bin filter=lfs -text\n";
        fs::write(package.join(".gitattributes"), attributes).unwrap();
        assert!(!is_finished(&checkout) && key_input(&package).is_none());
        finish(&checkout).unwrap();
        assert!(is_finished(&checkout));
        assert_eq!(key_input(&package).unwrap().1, "not filtered");
        assert_eq!(key_input(&checkout).unwrap().1, "not filtered");
    }
}

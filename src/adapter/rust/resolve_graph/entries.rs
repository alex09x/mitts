/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Packages and their dependency entries in the order and the form in which Cargo writes them.
//!
//! While a lock is put together, every entry is written in full, "name version (source)". At the
//! end it is shortened to "name" when one package has that name, and to "name version" when one
//! has that version. A package in a directory has no source to add.

use super::super::dependency_check::{parse_package_spec, source_without_precise};
use super::super::git_source::{GitReference, GitSource};
use super::super::lockfile::CargoLockPackage;
use std::cmp::Ordering;
use std::collections::HashMap;

pub(crate) fn full(name: &str, version: &str, source: Option<&str>) -> String {
    match source {
        Some(source) => format!("{name} {version} ({})", source_without_precise(source)),
        None => format!("{name} {version}"),
    }
}

/// Directories come first, then registries, then git: tags, branches, revisions, no reference.
fn rank(source: Option<&str>) -> (u8, Option<(u8, String)>, &str) {
    let source = source.unwrap_or_default();
    let git = GitSource::parse_unpinned(source).map(|git| match git.reference {
        GitReference::Tag(tag) => (0, tag),
        GitReference::Branch(branch) => (1, branch),
        GitReference::Rev(rev) => (2, rev),
        GitReference::Default => (3, String::new()),
    });
    let kinds = ["registry+", "sparse+", "git+"];
    let kind = kinds.iter().position(|kind| source.starts_with(kind));
    (kind.map_or(0, |kind| kind as u8 + 1), git, source)
}

pub(crate) fn compare(a: &CargoLockPackage, b: &CargoLockPackage) -> Ordering {
    let version = |p: &CargoLockPackage| semver::Version::parse(&p.version).ok();
    let sources = || rank(a.source.as_deref()).cmp(&rank(b.source.as_deref()));
    let by_name = a.name.cmp(&b.name);
    by_name.then_with(|| version(a).cmp(&version(b)).then_with(sources))
}

/// Shortens all entries, and drops those that are there twice: a normal and a build dependency
/// on one version are one entry.
pub(crate) fn shorten(packages: &mut [CargoLockPackage]) {
    let mut names: HashMap<String, usize> = HashMap::new();
    for package in packages.iter() {
        let versioned = full(&package.name, &package.version, None);
        for name in [package.name.clone(), versioned] {
            *names.entry(name).or_default() += 1;
        }
    }
    let is_shared = |name: &str| names.get(name).is_some_and(|count| *count > 1);
    for package in packages {
        let entries = package.dependencies.iter().map(|entry| {
            let (name, version, source) = parse_package_spec(entry);
            (name, version.unwrap_or_default(), source)
        });
        let mut entries: Vec<(&str, &str, Option<&str>)> = entries.collect();
        entries.sort_by(|a, b| (a.0, a.1, rank(a.2)).cmp(&(b.0, b.1, rank(b.2))));
        entries.dedup();
        let entries = entries.into_iter().map(|(name, version, source)| {
            let versioned = full(name, version, None);
            match (version, is_shared(name), is_shared(&versioned)) {
                ("", _, _) | (_, false, _) => name.to_string(),
                (_, true, false) => versioned,
                (_, true, true) => full(name, version, source),
            }
        });
        package.dependencies = entries.collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";
    const GIT: &str = "git+https://x.y/z?branch=a#0123";

    fn package(name: &str, version: &str, source: Option<&str>) -> CargoLockPackage {
        CargoLockPackage {
            name: name.into(),
            version: version.into(),
            source: source.map(str::to_string),
            checksum: None,
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn an_entry_says_as_much_as_it_takes_to_know_the_package() {
        let mut packages = vec![
            package("one", "1.0.0", Some(REGISTRY)),
            package("two", "1.0.0", Some(REGISTRY)),
            package("two", "2.0.0", Some(GIT)),
            package("same", "1.0.0", Some(GIT)),
            package("same", "1.0.0", Some(REGISTRY)),
            package("same", "1.0.0", None),
            package("app", "0.1.0", None),
        ];
        let entries: Vec<String> = packages[..6]
            .iter()
            .map(|p| full(&p.name, &p.version, p.source.as_deref()))
            .collect();
        packages[6].dependencies = [entries.clone(), entries].concat();
        shorten(&mut packages);
        assert_eq!(
            packages[6].dependencies,
            [
                "one".to_string(),
                "same 1.0.0".to_string(),
                format!("same 1.0.0 ({REGISTRY})"),
                "same 1.0.0 (git+https://x.y/z?branch=a)".to_string(),
                "two 1.0.0".to_string(),
                "two 2.0.0".to_string(),
            ]
        );
    }

    #[test]
    fn packages_are_sorted_by_version_and_source() {
        let mut packages = vec![
            package("a", "1.10.0", Some(REGISTRY)),
            package("a", "1.9.0", Some(GIT)),
            package("a", "1.9.0", Some(REGISTRY)),
            package("a", "1.9.0", None),
            package("Z", "1.0.0", None),
        ];
        packages.sort_by(compare);
        let sorted: Vec<String> = packages
            .iter()
            .map(|p| format!("{} {} {}", p.name, p.version, rank(p.source.as_deref()).0))
            .collect();
        assert_eq!(
            sorted,
            [
                "Z 1.0.0 0",
                "a 1.9.0 0",
                "a 1.9.0 1",
                "a 1.9.0 3",
                "a 1.10.0 1"
            ]
        );
    }
}

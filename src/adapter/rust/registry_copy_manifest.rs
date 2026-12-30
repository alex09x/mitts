/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependencies and features of an edited Cargo copy of a crates.io package (issue 109).
//!
//! Cargo builds its unpacked copy under `$CARGO_HOME/registry/src` as it finds it, edits
//! included, and Mitts does too (issue 143). But Cargo plans a registry package from the
//! index: its dependencies and features are the published ones whatever the copy's
//! `Cargo.toml` now says. Mitts planned from the copy's manifest, so a copy of either whose
//! `serde` dependency had lost `optional = true` turned serde's `alloc` and `derive` on, and
//! serde was built with `feature = "serde_derive"` but no `serde_derive` to link (E0463).

use super::fetcher::{CrateFetcher, FetchOptions};
use super::lockfile::CargoLockPackage;
use super::manifest::CargoToml;
use crate::core::cargo_registry_verify::{difference, Verdict};
use std::path::{Path, PathBuf};

pub(super) fn edited_reason(dir: &Path) -> Option<String> {
    match difference(dir)? {
        Verdict::Published => None,
        Verdict::Edited(reason) | Verdict::TargetOnly(reason) => Some(reason),
    }
}

/// `toml`, read from the copy in `dir`, with the published package's dependency and
/// feature tables when `dir` is an edited Cargo copy. Everything else (targets, build
/// script, edition, links) stays the copy's, as Cargo builds it. When the published
/// package cannot be had (offline, no archive in Cargo's cache), the copy's own tables.
pub(crate) fn with_published_dependencies(
    pkg: &CargoLockPackage,
    dir: &mut PathBuf,
    toml: CargoToml,
    fetcher: Option<&CrateFetcher>,
    fetch: &FetchOptions,
) -> CargoToml {
    if pkg.source.as_deref().is_some_and(|s| s.starts_with("git+"))
        || !crate::core::cargo_registry_copy::is_edited(dir)
    {
        return toml;
    }
    let published = fetcher
        .ok_or_else(|| anyhow::anyhow!("no source store"))
        .and_then(|f| f.fetch_package(pkg, fetch))
        .and_then(|found| {
            // The store's copy only: the edited one is never what the store holds.
            let published_dir = found
                .filter(|d| d.as_path() != dir)
                .ok_or_else(|| anyhow::anyhow!("not in the source store"))?;
            let manifest = CargoToml::from_file(&published_dir.join("Cargo.toml"))?;
            Ok((published_dir, manifest))
        });
    let verbose = crate::core::verbosity::level() >= 2;
    match published {
        Ok((clean, published)) => {
            if matches!(difference(dir), Some(Verdict::TargetOnly(_))) {
                // No files from the unpacked tree, even via include! or build.rs,
                // may enter a shared result under the published key.
                *dir = clean;
                return published;
            }
            if verbose {
                eprintln!(
                    "[mitts] {} {}: built from the edited copy {}, with the published dependencies and features",
                    pkg.name,
                    pkg.version,
                    dir.display()
                );
            }
            published_tables(toml, published)
        }
        Err(e) => {
            if verbose {
                eprintln!(
                    "[mitts] {} {}: the copy {} was edited and the published package is not at hand ({e}); its own dependencies and features are used",
                    pkg.name,
                    pkg.version,
                    dir.display()
                );
            }
            toml
        }
    }
}

/// The copy's manifest with the dependency and feature tables of the published one.
fn published_tables(mut copy: CargoToml, published: CargoToml) -> CargoToml {
    copy.dependencies = published.dependencies;
    copy.build_dependencies = published.build_dependencies;
    copy.dev_dependencies = published.dev_dependencies;
    copy.target = published.target;
    copy.features = published.features;
    copy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_dependency_and_feature_tables_are_the_published_ones() {
        let copy = CargoToml::parse(
            "[package]\nname = \"either\"\nversion = \"1.19.0\"\nedition = \"2018\"\nbuild = \"stub.rs\"\n\
             [features]\ndefault = [\"std\", \"serde\"]\nstd = []\n\
             [dependencies.serde]\nversion = \"1\"\nfeatures = [\"alloc\", \"derive\"]\n\
             [target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
        )
        .unwrap();
        let published = CargoToml::parse(
            "[package]\nname = \"either\"\nversion = \"1.19.0\"\nedition = \"2021\"\n\
             [features]\ndefault = [\"std\"]\nstd = []\n\
             [dependencies.serde]\nversion = \"1\"\noptional = true\nfeatures = [\"alloc\", \"derive\"]\n\
             [dev-dependencies]\nserde_json = \"1\"\n",
        )
        .unwrap();
        let merged = published_tables(copy, published);
        assert_eq!(merged.features["default"], vec!["std".to_string()]);
        assert!(matches!(
            &merged.dependencies["serde"],
            super::super::manifest::TomlDependency::Detailed(d) if d.optional == Some(true)
        ));
        assert!(merged.dev_dependencies.contains_key("serde_json"));
        assert!(
            merged.target.is_empty(),
            "the copy's added platform table is gone"
        );
        let package = merged.package.unwrap();
        assert_eq!(
            package.edition.as_deref(),
            Some("2018"),
            "the copy's own package"
        );
        assert!(format!("{:?}", package.build).contains("stub.rs"));
    }
}

/*
 * Mitts Build — workspace packages that are packaged together
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts package --workspace` before a release: `app` depends on `core` 2.0.0, which is in
//! the same command and not in the registry yet. Packages go in dependency order, and each
//! later one is resolved and verified against the archives already made, through a
//! `[patch.crates-io]` that never reaches an archive. The archived lock names `core` as the
//! registry package it is about to become, with the checksum of its archive.

use crate::adapter::rust::lockfile::CargoLock;
use crate::adapter::rust::registry_config::CRATES_IO_LOCK_SOURCE;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

struct Sibling {
    name: String,
    version: String,
    /// The unpacked archive.
    dir: PathBuf,
    checksum: String,
    metadata: Value,
}

/// The packages this command has already made.
#[derive(Default)]
pub struct Siblings {
    temp: Option<PathBuf>,
    packed: Vec<Sibling>,
}

impl Drop for Siblings {
    fn drop(&mut self) {
        if let Some(temp) = &self.temp {
            let _ = std::fs::remove_dir_all(temp);
        }
    }
}

/// `(name, requirement, is a dev-dependency)` of each dependency in registry metadata.
fn dependencies(metadata: &Value) -> impl Iterator<Item = (&str, &str, bool)> {
    metadata["deps"].as_array().into_iter().flatten().map(|d| {
        (
            d["name"].as_str().unwrap_or_default(),
            d["version_req"].as_str().unwrap_or("*"),
            d["kind"] == "dev",
        )
    })
}

impl Siblings {
    pub fn add(&mut self, metadata: &Value, archive: &[u8]) -> Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if self.temp.is_none() {
            let dir = std::env::temp_dir().join(format!(
                "mitts-siblings-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&dir)?;
            self.temp = Some(dir);
        }
        let temp = self.temp.as_ref().context("no directory for siblings")?;
        let text = |key: &str| {
            let value = metadata[key].as_str().map(str::to_owned);
            value.with_context(|| format!("package metadata has no {key}"))
        };
        let (name, version) = (text("name")?, text("vers")?);
        tar::Archive::new(flate2::read::GzDecoder::new(archive)).unpack(temp)?;
        self.packed.push(Sibling {
            dir: temp.join(format!("{name}-{version}")),
            checksum: crate::core::hash::Sha256::digest(archive),
            metadata: metadata.clone(),
            name,
            version,
        });
        Ok(())
    }

    /// The siblings the package reaches through its dependencies.
    fn needed(&self, metadata: &Value) -> Vec<&Sibling> {
        let mut found: Vec<&Sibling> = Vec::new();
        let mut queue = vec![(metadata, true)];
        while let Some((from, dev_too)) = queue.pop() {
            for (name, requirement, dev) in dependencies(from) {
                let matching = self.packed.iter().find(|s| {
                    s.name == name
                        && (dev_too || !dev)
                        && semver::VersionReq::parse(requirement)
                            .ok()
                            .zip(semver::Version::parse(&s.version).ok())
                            .is_some_and(|(req, version)| req.matches(&version))
                });
                if let Some(sibling) = matching {
                    if !found.iter().any(|f| f.name == sibling.name) {
                        found.push(sibling);
                        queue.push((&sibling.metadata, false));
                    }
                }
            }
        }
        found
    }

    /// `manifest` with a patch for each sibling it needs.
    pub fn patched(&self, manifest: &str, metadata: &Value) -> Result<String> {
        let needed = self.needed(metadata);
        if needed.is_empty() {
            return Ok(manifest.to_owned());
        }
        let mut table: toml::Table = toml::from_str(manifest)?;
        let mut patches = toml::Table::new();
        for sibling in needed {
            let path = sibling.dir.to_string_lossy().into_owned();
            let entry = toml::Table::from_iter([("path".to_string(), path.into())]);
            patches.insert(sibling.name.clone(), entry.into());
        }
        let patch = toml::Table::from_iter([("crates-io".to_string(), patches.into())]);
        table.insert("patch".into(), patch.into());
        Ok(toml::to_string(&table)?)
    }

    /// Turns the patched entries of a fresh lock into the registry packages they will be.
    pub fn publish_in(&self, lock: &mut CargoLock) {
        for package in lock.packages.iter_mut().filter(|p| p.source.is_none()) {
            if let Some(sibling) = self.sibling(&package.name, &package.version) {
                package.source = Some(CRATES_IO_LOCK_SOURCE.to_string());
                package.checksum = Some(sibling.checksum.clone());
            }
        }
    }

    fn sibling(&self, name: &str, version: &str) -> Option<&Sibling> {
        self.packed
            .iter()
            .find(|s| s.name == name && s.version == version)
    }

    /// Makes an unpacked archive buildable before its siblings are published: the opposite
    /// of [`Self::publish_in`], with the patches in its manifest.
    pub fn link_into(&self, root: &Path, metadata: &Value) -> Result<()> {
        if self.needed(metadata).is_empty() {
            return Ok(());
        }
        let manifest = root.join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)?;
        std::fs::write(&manifest, self.patched(&text, metadata)?)?;
        let lock_path = root.join("Cargo.lock");
        let mut lock = CargoLock::from_file(&lock_path)?;
        for package in &mut lock.packages {
            if self.sibling(&package.name, &package.version).is_some() {
                package.source = None;
                package.checksum = None;
            }
        }
        std::fs::write(&lock_path, lock.to_string_formatted())?;
        Ok(())
    }
}

/// Dependencies before the packages that use them. A dev-dependency counts unless it closes
/// a cycle, which Cargo allows.
pub fn in_dependency_order(manifests: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if manifests.len() < 2 {
        return Ok(manifests);
    }
    let mut rest = Vec::new();
    for manifest in manifests {
        let metadata = super::registry_metadata::from_manifest(&manifest)?;
        rest.push((manifest, metadata));
    }
    let mut ordered = Vec::new();
    while !rest.is_empty() {
        let waits = |(_, metadata): &(PathBuf, Value), dev_too: bool| {
            dependencies(metadata).any(|(name, _, dev)| {
                (dev_too || !dev)
                    && metadata["name"] != name
                    && rest.iter().any(|(_, other)| other["name"] == name)
            })
        };
        let next = rest
            .iter()
            .position(|package| !waits(package, true))
            .or_else(|| rest.iter().position(|package| !waits(package, false)))
            .unwrap_or(0);
        ordered.push(rest.remove(next).0);
    }
    Ok(ordered)
}

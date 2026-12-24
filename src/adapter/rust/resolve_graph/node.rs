/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One version of a package in the graph, with the features and dependencies turned on so far.

use super::super::local_packages::LocalPackage;
use super::super::sparse_index::{SparseIndexDep, SparseIndexEntry};
use super::Asked;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) struct Node {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) source: Option<String>,
    pub(super) checksum: String,
    pub(super) deps: Vec<SparseIndexDep>,
    pub(super) features: HashMap<String, Vec<String>>,
    /// Optional dependencies without a `dep:` reference have an implicit feature.
    implicit: HashSet<String>,
    enabled: BTreeSet<String>,
    pub(super) activated: HashSet<String>,
    pub(super) requested: HashSet<String>,
    /// Per edge what was asked for: one package may depend on two versions of a crate under
    /// two names (serde_with: `schemars` 0.9 and 1), and each must stay.
    pub(super) dependencies: BTreeSet<Asked>,
    /// A git or path package: there is no other version of it to try.
    pub(super) is_local: bool,
}

impl Node {
    pub(super) fn local(package: &LocalPackage) -> Self {
        Self {
            source: package.source.clone(),
            is_local: true,
            ..Self::from_entry(&package.entry, "")
        }
    }

    pub(super) fn from_entry(entry: &SparseIndexEntry, source: &str) -> Self {
        let deps: Vec<SparseIndexDep> = entry
            .deps
            .iter()
            .filter(|d| d.kind.as_deref() != Some("dev"))
            .cloned()
            .collect();
        let features = all_features(entry);
        let explicit: HashSet<String> = features
            .values()
            .flatten()
            .filter_map(|v| v.strip_prefix("dep:").map(str::to_string))
            .collect();
        let implicit = deps
            .iter()
            .filter(|d| d.optional && !explicit.contains(&d.name))
            .map(|d| d.name.clone())
            .collect();
        Self {
            name: entry.name.clone(),
            version: entry.vers.clone(),
            source: Some(source.to_string()),
            checksum: entry.cksum.clone(),
            deps,
            features,
            implicit,
            enabled: BTreeSet::new(),
            activated: HashSet::new(),
            requested: HashSet::new(),
            dependencies: BTreeSet::new(),
            is_local: false,
        }
    }

    fn is_optional(&self, dep: &str) -> bool {
        self.deps.iter().any(|d| d.name == dep && d.optional)
    }

    /// Enables features, closing over their definitions; returns features newly requested
    /// on dependencies (by dependency name).
    pub(super) fn enable(&mut self, feats: &[String]) -> HashMap<String, Vec<String>> {
        let mut dep_reqs: HashMap<String, Vec<String>> = HashMap::new();
        let mut stack: Vec<String> = feats.to_vec();
        while let Some(f) = stack.pop() {
            if let Some(vals) = self.features.get(&f).cloned() {
                if !self.enabled.insert(f) {
                    continue;
                }
                for v in vals {
                    if let Some(d) = v.strip_prefix("dep:") {
                        self.activate(d);
                    } else if let Some((d, df)) = v.split_once('/') {
                        // `dep?/feat` is weak: a build leaves an inactive optional dependency
                        // out. Cargo's resolver, and so Cargo.lock, still includes it with the
                        // requested feature; a lockfile that omitted it is rejected by
                        // `cargo --locked`. Whether the build uses it is decided by the
                        // feature graph, not here.
                        let d = d.strip_suffix('?').unwrap_or(d);
                        self.activate(d);
                        dep_reqs
                            .entry(d.to_string())
                            .or_default()
                            .push(df.to_string());
                    } else {
                        stack.push(v);
                    }
                }
            } else if self.implicit.contains(&f) && self.enabled.insert(f.clone()) {
                self.activate(&f);
            }
            // An unknown feature on a dependency is ignored, as Cargo ignores it there.
        }
        dep_reqs
    }

    fn activate(&mut self, dep: &str) {
        if self.is_optional(dep) {
            self.activated.insert(dep.to_string());
        }
    }
}

/// Whether an already chosen node offers `wanted`. A git or path node has no
/// other version that might, so it is taken as it is.
pub(super) fn node_offers(node: &Node, wanted: &[String]) -> bool {
    if node.is_local {
        return true;
    }
    wanted
        .iter()
        .all(|f| f == "default" || node.features.contains_key(f) || node.implicit.contains(f))
}

/// The feature table crates.io publishes in two parts: `features2` holds the ones that use
/// `dep:` or `?/` syntax, which older Cargo versions could not read.
pub(super) fn all_features(entry: &SparseIndexEntry) -> HashMap<String, Vec<String>> {
    let mut features = entry.features.clone();
    for (name, values) in &entry.features2 {
        features
            .entry(name.clone())
            .or_default()
            .extend(values.iter().cloned());
    }
    features
}

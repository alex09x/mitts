// Mitts Build — replay a verified GCC dependency search across checkouts.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::hasher::Stamp;
use super::job::Shared;
use super::ninja::{canonicalize, Edge};
use super::portable::{Candidate, Roots};
use super::preprocess::Probe;
use super::trace::Access;
use super::{freshness, toolchain};
use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::SystemTime;

#[derive(Serialize, Deserialize)]
struct Search {
    digest: String,
    headers: Vec<String>,
    missing: Vec<String>,
    dirs: Vec<String>,
    tools: BTreeMap<String, Stamp>,
}

fn expand(roots: &Roots, name: &str) -> Option<String> {
    for (root, tag) in &roots.roots {
        if let Some(rest) = name.strip_prefix(tag) {
            return Some(format!("{root}{rest}"));
        }
        if name == tag.trim_end_matches('/') {
            return Some(root.trim_end_matches('/').to_owned());
        }
    }
    Some(name.strip_prefix("external:")?.to_owned())
}

fn index(shared: &Shared<'_>, edge: &Edge) -> Option<String> {
    let roots = shared.roots.as_ref()?;
    let args = roots.arguments(edge)?;
    let driver = toolchain::tool_identity(Path::new(&args[0]), shared.hasher)?;
    let mut bytes = roots.command_key(edge)?;
    // Relative search lists and environment-provided compiler helpers do
    // not have the same interpretation in a different working directory.
    for name in [
        "CPATH",
        "CPLUS_INCLUDE_PATH",
        "C_INCLUDE_PATH",
        "GCC_EXEC_PREFIX",
        "COMPILER_PATH",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "DEPENDENCIES_OUTPUT",
        "SUNPRO_DEPENDENCIES",
        "GCC_COMPARE_DEBUG",
    ] {
        if std::env::var_os(name).is_some_and(|v| !v.is_empty()) {
            return None;
        }
    }
    if args.iter().any(|arg| arg.ends_with("=native")) {
        return None;
    }
    bytes.extend_from_slice(driver.as_bytes());
    bytes.extend_from_slice(b"gcc-search-v2");
    Some(Sha256::digest(&bytes))
}

fn checksum(index: &str, object: &str, text: &str) -> String {
    Sha256::digest(format!("{index}\n{object}\n{text}").as_bytes())
}

impl Search {
    fn valid(&self, roots: &Roots) -> Option<()> {
        for path in &self.missing {
            let real = expand(roots, path)?;
            if !matches!(std::fs::metadata(real), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                return None;
            }
        }
        for path in &self.dirs {
            if !Path::new(&expand(roots, path)?).is_dir() {
                return None;
            }
        }
        for (path, stamp) in &self.tools {
            if Stamp::of(Path::new(path))? != *stamp {
                return None;
            }
        }
        Some(())
    }

    fn probe(&self, roots: &Roots, edge: &Edge, started: i128) -> Option<Probe> {
        self.valid(roots)?;
        let mut depfile = format!("{}:", edge.outputs.first()?);
        let mut paths = Vec::with_capacity(self.headers.len());
        for header in &self.headers {
            let path = expand(roots, header)?;
            if !header.starts_with("external:")
                && Path::new(&path).canonicalize().ok()? != Path::new(&path)
            {
                return None;
            }
            if !path.starts_with('/') || path.contains(['\n', '\r', '\t', '\\', ':']) {
                return None;
            }
            depfile.push(' ');
            depfile.push_str(
                &path
                    .replace('$', "$$")
                    .replace('#', "\\#")
                    .replace(' ', "\\ "),
            );
            paths.push(path);
        }
        depfile.push('\n');
        paths.sort();
        Some(Probe {
            text: self.digest.clone(),
            paths,
            started,
            observations: None,
            portable: Some(Candidate {
                digest: self.digest.clone(),
                depfile,
            }),
        })
    }
}

pub(super) fn record(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    inputs: &[(String, String)],
    key: &str,
) -> Option<()> {
    let store = shared.store?;
    let roots = shared.roots.as_ref()?;
    let observations = probe.observations.as_ref()?;
    let index = index(shared, edge)?;
    let mut headers = HashSet::new();
    let mut search = Search {
        digest: probe.portable.as_ref()?.digest.clone(),
        headers: Vec::new(),
        dirs: Vec::new(),
        missing: Vec::new(),
        tools: BTreeMap::new(),
    };
    for (path, _) in inputs {
        if !path.starts_with('/') {
            return None;
        }
        if !roots.name(path).starts_with("external:")
            && Path::new(path).canonicalize().ok()? != Path::new(path)
        {
            return None;
        }
        search.headers.push(roots.name(path));
        headers.insert(path.clone());
    }
    for (raw, access) in observations {
        let name = roots.name(raw);
        match access {
            Access::Missing => search.missing.push(name),
            Access::Directory => search.dirs.push(name),
            Access::File => {
                let path = canonicalize(raw);
                if inputs.binary_search_by(|(p, _)| p.cmp(&path)).is_ok() {
                    headers.remove(&path);
                } else if name.starts_with("external:") {
                    search.tools.insert(raw.clone(), Stamp::of(Path::new(raw))?);
                } else {
                    return None;
                }
            }
        }
    }
    if !headers.is_empty() || !probe.stable(shared.build_dir, inputs) {
        return None;
    }
    search.valid(roots)?;
    let text = super::packed::encode(&serde_json::to_string(&search).ok()?)?;
    let hash = checksum(&index, key, &text);
    store
        .ac
        .record_manifest_entry(&index, vec![(hash, text)], key)
        .ok()
}

pub(super) struct Verified {
    pub probe: Probe,
    pub inputs: Vec<(String, String)>,
    pub key: String,
}

pub(super) fn lookup(shared: &Shared<'_>, edge: &Edge) -> Option<Verified> {
    if !super::trace::enabled() {
        return None;
    }
    let started = freshness::nanos(SystemTime::now());
    let roots = shared.roots.as_ref()?;
    let index = index(shared, edge)?;
    let manifest = shared.store?.ac.get_manifest(&index).ok()??;
    if manifest.base_key != index {
        return None;
    }
    for record in manifest.entries.iter().rev().take(4) {
        let [(hash, text)] = record.extra_inputs.as_slice() else {
            continue;
        };
        if checksum(&index, &record.result_key, text) != *hash {
            continue;
        }
        let search: Search = serde_json::from_slice(&super::packed::decode(text)?).ok()?;
        let Some(probe) = search.probe(roots, edge, started) else {
            continue;
        };
        let inputs = probe
            .paths
            .iter()
            .map(|p| Some((p.clone(), shared.hasher.hash(Path::new(p))?)))
            .collect::<Option<Vec<_>>>();
        let Some(inputs) = inputs else { continue };
        if probe.stable(shared.build_dir, &inputs)
            && roots.key(shared, &probe, &inputs, edge)? == record.result_key
        {
            return Some(Verified {
                probe,
                inputs,
                key: record.result_key.clone(),
            });
        }
    }
    None
}

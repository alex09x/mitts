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

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Search {
    pub digest: String,
    pub headers: Vec<String>,
    pub missing: Vec<String>,
    pub dirs: Vec<String>,
    pub tools: BTreeMap<String, Stamp>,
    // The digest names preprocessed text this search never re-reads, so the
    // contents of every header it found must still match. The cache key
    // itself leaves them out (see Roots::key).
    #[serde(default)]
    pub contents: String,
}

fn contents(roots: &Roots, inputs: &[(String, String)]) -> Option<String> {
    let mut named: Vec<_> = inputs.iter().map(|(p, h)| (roots.name(p), h)).collect();
    named.sort();
    Some(Sha256::digest(&serde_json::to_vec(&named).ok()?))
}

pub(super) fn expand(roots: &Roots, name: &str) -> Option<String> {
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

pub(super) fn index(shared: &Shared<'_>, edge: &Edge) -> Option<String> {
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
    bytes.extend_from_slice(b"gcc-search-v3");
    Some(Sha256::digest(&bytes))
}

fn checksum(index: &str, object: &str, text: &str) -> String {
    Sha256::digest(format!("{index}\n{object}\n{text}").as_bytes())
}

// GCC often tries hundreds of bits/*.h names in a nonexistent include
// subdirectory. Only group literal siblings, and never cache absence across
// validations. A newly created directory forces individual checks again.
fn check_missing(paths: &[String], mut absent: impl FnMut(&str) -> bool) -> bool {
    fn parent(path: &str) -> Option<&str> {
        path.rsplit_once('/').map(|(dir, _)| dir)
    }
    paths.chunk_by(|a, b| parent(a) == parent(b)).all(|group| {
        (group.len() > 1 && parent(&group[0]).is_some_and(&mut absent))
            || group.iter().all(|path| absent(path))
    })
}

impl Search {
    pub(super) fn valid(&self, roots: &Roots) -> Option<()> {
        check_missing(&self.missing, |path| {
            expand(roots, path).is_some_and(|real| {
                !real.is_empty()
                    && std::fs::metadata(real)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
        })
        .then_some(())?;
        self.present(roots)
    }

    // The directories GCC opened and the helper programs it ran are still
    // there and unchanged. Cheap: a few dozen stats per graph.
    pub(super) fn present(&self, roots: &Roots) -> Option<()> {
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
            clock_only: false,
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
        contents: contents(roots, inputs)?,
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
    if shared.hasher.local.enabled {
        shared
            .hasher
            .local
            .note(edge, index.clone(), search, inputs);
    }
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
        if !search.contents.is_empty()
            && contents(roots, &inputs).as_ref() == Some(&search.contents)
            && probe.stable(shared.build_dir, &inputs)
            && roots.key(shared, &probe, &inputs, edge)? == record.result_key
        {
            shared.hasher.local.note(edge, index, search, &inputs);
            return Some(Verified {
                probe,
                inputs,
                key: record.result_key.clone(),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::check_missing;

    #[test]
    fn absent_parent_is_checked_once_and_never_hides_a_new_header() {
        let root = tempfile::tempdir().unwrap();
        let paths = ["bits/a", "bits/b", "bits-extra/c"].map(String::from);
        let mut seen = Vec::new();
        assert!(check_missing(&paths, |name| {
            seen.push(name.to_owned());
            !root.path().join(name).exists()
        }));
        assert_eq!(seen, ["bits", "bits-extra/c"]);
        std::fs::create_dir(root.path().join("bits")).unwrap();
        assert!(check_missing(&paths, |p| !root.path().join(p).exists()));
        std::fs::write(root.path().join("bits/b"), b"new").unwrap();
        assert!(!check_missing(&paths, |p| !root.path().join(p).exists()));
    }
}

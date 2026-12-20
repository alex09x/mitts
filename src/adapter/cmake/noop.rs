// Mitts Build — answer an unchanged CMake build from file stamps alone.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A no-op build parses `build.ninja`, rebuilds every key and finds that
//! nothing changed. After a successful build Mitts records the stamp of every
//! file that went into a freshness decision or a key: the manifest files,
//! every planned edge's inputs, outputs and depfile entries, every file the
//! hasher read (compilers, linkers, runtime files, libraries) and the library
//! search directories. When all of them, the Mitts binary, the options and
//! the compiler environment are unchanged, the build is up to date without
//! reading the graph.
//!
//! Stamps decide exactly as the regular path does: outputs by stamp, other
//! files by content behind a stamp memo. A non-output file modified less than
//! two seconds before the snapshot is checked by content, since a second
//! write in the same clock tick can keep its stamp.

use super::binary;
use super::classify::{self, Kind};
use super::hasher::{Memo, Stamp};
use super::local::{guard, SearchCover};
use super::ninja::{canonicalize, Manifest};
use super::state::{self, State};
use super::{graph, portable, toolchain, CmakeBuildOptions};
use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 6;

mod partial;
mod search;
pub(super) use partial::trusted;
pub(super) use search::SearchedDir;

/// What the snapshot says about this build.
pub(super) enum Verdict {
    Unchanged(usize),
    /// Only these files of edges changed; the searched directories still hold.
    Changed {
        paths: HashSet<PathBuf>,
        searched: Vec<SearchedDir>,
    },
    Unknown,
}
const RACY_NS: i128 = 2_000_000_000;

#[derive(Serialize, Deserialize)]
struct Snapshot {
    schema: u32,
    context: String,
    exe: Option<Stamp>,
    state: Stamp,
    count: usize,
    /// Path, stamp (`None`: absent or not a file) and, for a racy non-output, its hash.
    /// Files of planned edges: inputs, outputs and depfile entries.
    files: Vec<(PathBuf, Option<Stamp>, Option<String>)>,
    /// Files every key or the graph itself depends on: manifests, compilers,
    /// runtime files, libraries. Any change here needs the full path.
    #[serde(default)]
    globals: Vec<(PathBuf, Option<Stamp>, Option<String>)>,
    dirs: Vec<(PathBuf, Option<Stamp>)>,
    /// With --portable: the directories holding every path GCC searched,
    /// with the names in them that matter (see `search`).
    #[serde(default)]
    searched: Vec<SearchedDir>,
    /// Directories GCC opened in local clock proofs: they must still exist.
    #[serde(default)]
    listed: Vec<PathBuf>,
}

fn file(build: &Path) -> PathBuf {
    build.join(".mitts").join("cmake-noop.bin")
}

fn exe() -> Option<Stamp> {
    Stamp::of(&std::env::current_exe().ok()?)
}

fn context(build: &Path, options: &CmakeBuildOptions) -> String {
    let text = format!(
        "{}\n{}\n{:?}\n{}\n{}\n{}\n{}\n{:?}",
        env!("CARGO_PKG_VERSION"),
        build.display(),
        options.targets,
        options.mitts_link,
        options.no_cache,
        options.portable,
        toolchain::environment(),
        (
            std::env::var_os("MITTS_CMAKE_SOURCE_ROOT"),
            std::env::var_os("MITTS_CMAKE_TRACE"),
            super::remote::destination()
        ),
    );
    Sha256::digest(text.as_bytes())
}

fn eligible(_options: &CmakeBuildOptions) -> bool {
    cfg!(target_os = "linux")
}

fn moved(path: &Path, stamp: &Option<Stamp>, hash: &Option<String>) -> bool {
    Stamp::of(path) != *stamp
        || hash
            .as_ref()
            .is_some_and(|h| Sha256::digest_file(path).ok().as_ref() != Some(h))
}

pub(super) fn check(build: &Path, options: &CmakeBuildOptions) -> Verdict {
    verdict(build, options).unwrap_or(Verdict::Unknown)
}

fn verdict(build: &Path, options: &CmakeBuildOptions) -> Option<Verdict> {
    if !eligible(options) {
        return None;
    }
    let snap: Snapshot = binary::read(&file(build), binary::NOOP, 128 << 20)?;
    if snap.schema != SCHEMA
        || snap.context != context(build, options)
        || snap.exe != exe()
        || Stamp::of(&state::path(build))? != snap.state
    {
        return None;
    }
    for (dir, stamp) in &snap.dirs {
        if Stamp::of_any(dir) != *stamp {
            return None;
        }
    }
    if options.portable {
        let roots = portable::Roots::load(build).ok()?;
        if !guard::roots_canonical(&roots) {
            return None;
        }
        if !snap.searched.iter().all(SearchedDir::holds)
            || !snap.listed.iter().all(|dir| dir.is_dir())
        {
            return None;
        }
    }
    if snap.globals.iter().any(|(p, s, h)| moved(p, s, h)) {
        return None;
    }
    let paths: HashSet<PathBuf> = snap
        .files
        .iter()
        .filter(|(p, s, h)| moved(p, s, h))
        .map(|(p, _, _)| p.clone())
        .collect();
    Some(if paths.is_empty() {
        Verdict::Unchanged(snap.count)
    } else {
        Verdict::Changed {
            paths,
            searched: snap.searched,
        }
    })
}

fn unavailable(build: &Path) -> PathBuf {
    build.join(".mitts").join("cmake-noop.none")
}

pub(super) fn discard(build: &Path) {
    let _ = std::fs::remove_file(file(build));
    let _ = std::fs::remove_file(unavailable(build));
}

/// A snapshot that did not match is stale; this build records a new one.
pub(super) fn forget_stale(build: &Path) {
    let _ = std::fs::remove_file(file(build));
}

/// Whether the last build left a snapshot, or found that it could not. When
/// neither, the next unchanged build takes the full path once to record it.
pub(super) fn settled(build: &Path) -> bool {
    file(build).is_file() || unavailable(build).is_file()
}

/// Record the snapshot after a successful build, or remove a stale one.
/// True when a snapshot now stands for this build.
pub(super) fn save(
    build: &Path,
    options: &CmakeBuildOptions,
    manifest: &Manifest,
    state: &State,
    seen: HashMap<PathBuf, Memo>,
    cover: SearchCover,
    count: usize,
) -> bool {
    discard(build);
    let path = file(build);
    if !eligible(options) {
        return false;
    }
    let Some(snap) = collect(build, options, manifest, state, seen, &cover, count) else {
        // Glob checks, symbolic targets or untraced compiles: the local plan
        // answers unchanged builds instead.
        let _ = std::fs::write(unavailable(build), b"");
        return false;
    };
    binary::write(&path, binary::NOOP, 128 << 20, &snap, &[]).is_ok()
}

fn collect(
    build: &Path,
    options: &CmakeBuildOptions,
    manifest: &Manifest,
    state: &State,
    seen: HashMap<PathBuf, Memo>,
    cover: &SearchCover,
    count: usize,
) -> Option<Snapshot> {
    // Glob verification runs on every build, as in Ninja.
    if manifest.edges.iter().any(|e| e.rule == "VERIFY_GLOBS") {
        return None;
    }
    let producers = graph::producers(manifest).ok()?;
    let mut wanted = graph::targets(manifest, &options.targets);
    if producers.contains_key("build.ninja") {
        wanted.push("build.ninja".into());
    }
    let plan = graph::plan(manifest, &producers, &wanted, build).ok()?;
    let now = super::freshness::nanos(std::time::SystemTime::now());
    let (searched, listed, read) = if options.portable {
        searched(build, manifest, state, &plan.edges, cover, now)?
    } else {
        Default::default()
    };
    // Path -> (is an output of this build, hash when known, global).
    let mut files: BTreeMap<PathBuf, (bool, Option<String>, bool)> = BTreeMap::new();
    let absolute = |name: &str| build.join(canonicalize(name));
    for name in &manifest.files {
        files.insert(absolute(name), (false, None, true));
    }
    // Files a local clock proof read belong to its edge (see `partial`).
    for path in read {
        files.entry(path).or_insert((false, None, false));
    }
    let mut deps: HashSet<&str> = HashSet::new();
    let mut include_dirs = HashSet::new();
    for &i in &plan.edges {
        let edge = &manifest.edges[i];
        if edge.is_phony() {
            for input in &edge.inputs {
                files.entry(absolute(input)).or_insert((false, None, false));
            }
            continue;
        }
        // An edge that never ran (CMake's regeneration after configure) has
        // no record; its inputs and outputs still decide.
        let record = state.edges.get(edge.outputs.first()?);
        if classify::edge_kind(edge) == Kind::Compile
            && !options.portable
            && record.is_some_and(|r| r.key.is_some())
        {
            super::header_search::Search::new(build, edge)?
                .watch(record?.discovered.iter(), &mut include_dirs)?;
        }
        // With --portable a local clock proof's inputs are in `searched`.
        let clocked = record
            .and_then(|r| r.preprocessed.as_ref())
            .is_some_and(|p| p.local_clock.is_some());
        if clocked && !options.portable {
            return None;
        }
        for output in &edge.outputs {
            // A missing output (a symbolic target) makes the edge run every time.
            Stamp::of(&absolute(output))?;
            files
                .entry(absolute(output))
                .and_modify(|e| e.0 = true)
                .or_insert((true, None, false));
        }
        for input in edge.data_inputs() {
            files.entry(absolute(input)).or_insert((false, None, false));
        }
        // Hundreds of edges name the same headers: collect the names first.
        deps.extend(
            record
                .iter()
                .flat_map(|r| r.discovered.iter())
                .map(|(p, _)| p.as_str()),
        );
    }
    for dep in deps {
        files.entry(absolute(dep)).or_insert((false, None, false));
    }
    for (path, memo) in seen {
        files.entry(path).or_insert((false, Some(memo.hash), true));
    }
    for (tool, _) in &cover.tools {
        files
            .entry(PathBuf::from(tool))
            .or_insert((false, None, true));
    }
    let (mut entries, mut globals) = (Vec::new(), Vec::new());
    for (path, (output, known, global)) in files {
        let stamp = Stamp::of(&path);
        let racy = stamp.is_some_and(|s| now - s.mtime_ns < RACY_NS || now - s.ctime_ns < RACY_NS);
        let hash = match (output, racy) {
            (false, true) => Some(known.or_else(|| Sha256::digest_file(&path).ok())?),
            _ => None,
        };
        if global {
            globals.push((path, stamp, hash));
        } else {
            entries.push((path, stamp, hash));
        }
    }
    // A new library in a search directory can change what `-l` resolves to.
    let mut dirs: Vec<PathBuf> = state
        .searches
        .values()
        .flat_map(|s| s.library_dirs().iter().cloned())
        .collect();
    for &i in &plan.edges {
        let edge = &manifest.edges[i];
        if classify::edge_kind(edge) != Kind::Link {
            continue;
        }
        if let Ok(plan) = classify::classify(edge, build) {
            dirs.extend(plan.search_dirs);
        }
    }
    dirs.extend(include_dirs);
    dirs.sort();
    dirs.dedup();
    let dirs = dirs
        .into_iter()
        .map(|dir| {
            let stamp = Stamp::of_any(&dir);
            (dir, stamp)
        })
        .collect();
    Some(Snapshot {
        schema: SCHEMA,
        context: context(build, options),
        exe: exe(),
        state: Stamp::of(&state::path(build))?,
        count,
        files: entries,
        globals,
        dirs,
        searched,
        listed,
    })
}

// Every portable compile that carries a proof must have had its search
// validated in this build (or been trusted from the last snapshot, whose
// directories carry over). Compiles without a proof (their probe fails)
// keep the depfile check here too.
fn searched(
    build: &Path,
    manifest: &Manifest,
    state: &State,
    edges: &[usize],
    cover: &SearchCover,
    now: i128,
) -> Option<Searched> {
    let roots = portable::Roots::load(build).ok()?;
    // Local clock proofs list raw paths; keep them apart from search names.
    let (mut absent, mut listed, mut read) = (Vec::new(), Vec::new(), Vec::new());
    for &i in edges {
        let edge = &manifest.edges[i];
        if classify::edge_kind(edge) != Kind::Compile || roots.apply(edge).is_none() {
            continue;
        }
        let output = edge.outputs.first()?;
        let Some(proof) = state
            .edges
            .get(output)
            .and_then(|r| r.preprocessed.as_ref())
        else {
            continue;
        };
        if let Some(clock) = &proof.local_clock {
            let (files, missing, directories) = clock.parts();
            read.extend(files.iter().map(|(path, _)| PathBuf::from(path)));
            absent.extend(missing.iter().cloned());
            listed.extend(directories.iter().map(PathBuf::from));
        } else if !cover.outputs.contains(output) && !cover.trusted.contains(output) {
            return None;
        }
    }
    let dirs = search::collect(cover, &roots, &absent, now, RACY_NS)?;
    listed.sort();
    listed.dedup();
    Some((dirs, listed, read))
}

type Searched = (Vec<SearchedDir>, Vec<PathBuf>, Vec<PathBuf>);

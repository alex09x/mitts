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

use super::classify::{self, Kind};
use super::hasher::{Memo, Stamp};
use super::local::{guard, SearchCover};
use super::ninja::{canonicalize, Manifest};
use super::state::{self, State};
use super::{graph, portable, toolchain, CmakeBuildOptions};
use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 2;
const RACY_NS: i128 = 2_000_000_000;

#[derive(Serialize, Deserialize)]
struct Snapshot {
    schema: u32,
    context: String,
    exe: Option<Stamp>,
    state: Stamp,
    count: usize,
    /// Path, stamp (`None`: absent or not a file) and, for a racy non-output, its hash.
    files: Vec<(PathBuf, Option<Stamp>, Option<String>)>,
    dirs: Vec<(PathBuf, Option<Stamp>)>,
    /// With --portable: the directories holding every path GCC searched,
    /// by their own stamp. A new header that would shadow one in use has to
    /// be created in one of them, which changes its stamp.
    #[serde(default)]
    searched: Vec<(PathBuf, Option<Stamp>)>,
}

fn file(build: &Path) -> PathBuf {
    build.join(".mitts").join("cmake-noop.json")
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
            std::env::var_os("MITTS_CMAKE_TRACE")
        ),
    );
    Sha256::digest(text.as_bytes())
}

fn eligible(_options: &CmakeBuildOptions) -> bool {
    cfg!(target_os = "linux")
}

/// `Some(count)` when nothing could have changed since the snapshot.
pub(super) fn check(build: &Path, options: &CmakeBuildOptions) -> Option<usize> {
    if !eligible(options) {
        return None;
    }
    let bytes = std::fs::read(file(build)).ok()?;
    let snap: Snapshot = serde_json::from_slice(&bytes).ok()?;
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
        for (dir, stamp) in &snap.searched {
            if Stamp::of_dir(dir).as_ref() != Some(stamp) {
                return None;
            }
        }
    }
    for (path, stamp, hash) in &snap.files {
        if Stamp::of(path) != *stamp {
            return None;
        }
        if let Some(hash) = hash {
            if Sha256::digest_file(path).ok().as_ref() != Some(hash) {
                return None;
            }
        }
    }
    Some(snap.count)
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
pub(super) fn save(
    build: &Path,
    options: &CmakeBuildOptions,
    manifest: &Manifest,
    state: &State,
    seen: HashMap<PathBuf, Memo>,
    cover: SearchCover,
    count: usize,
) {
    discard(build);
    let path = file(build);
    if !eligible(options) {
        return;
    }
    let Some(snap) = collect(build, options, manifest, state, seen, &cover, count) else {
        // Only a lasting reason (glob checks, symbolic targets, untraced
        // compiles) should stop the next build from trying again; a
        // directory changed in the last two seconds is not one.
        if !cover.racy.get() {
            let _ = std::fs::write(unavailable(build), b"");
        }
        return;
    };
    if let Ok(bytes) = serde_json::to_vec(&snap) {
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(tmp);
        }
    }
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
    let (searched, read) = if options.portable {
        searched(build, manifest, state, &plan.edges, cover, now)?
    } else {
        Default::default()
    };
    // Path -> (is an output of this build, hash when known).
    let mut files: BTreeMap<PathBuf, (bool, Option<String>)> = BTreeMap::new();
    let absolute = |name: &str| build.join(canonicalize(name));
    for name in &manifest.files {
        files.insert(absolute(name), (false, None));
    }
    for path in read {
        files.entry(path).or_insert((false, None));
    }
    for &i in &plan.edges {
        let edge = &manifest.edges[i];
        if edge.is_phony() {
            for input in &edge.inputs {
                files.entry(absolute(input)).or_insert((false, None));
            }
            continue;
        }
        // An edge that never ran (CMake's regeneration after configure) has
        // no record; its inputs and outputs still decide.
        let record = state.edges.get(edge.outputs.first()?);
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
            files.insert(absolute(output), (true, None));
        }
        for input in edge.data_inputs() {
            files.entry(absolute(input)).or_insert((false, None));
        }
        for (dep, _) in record.iter().flat_map(|r| &r.discovered) {
            files.entry(absolute(dep)).or_insert((false, None));
        }
    }
    for (path, memo) in seen {
        files.entry(path).or_insert((false, Some(memo.hash)));
    }
    for (tool, _) in &cover.tools {
        files.entry(PathBuf::from(tool)).or_insert((false, None));
    }
    let mut entries = Vec::with_capacity(files.len());
    for (path, (output, known)) in files {
        let stamp = Stamp::of(&path);
        let racy = stamp.is_some_and(|s| now - s.mtime_ns < RACY_NS || now - s.ctime_ns < RACY_NS);
        let hash = match (output, racy) {
            (false, true) => Some(known.or_else(|| Sha256::digest_file(&path).ok())?),
            _ => None,
        };
        entries.push((path, stamp, hash));
    }
    // A new library in a search directory can change what `-l` resolves to.
    let mut dirs: Vec<PathBuf> = state
        .searches
        .values()
        .flat_map(|s| s.library_dirs().iter().cloned())
        .collect();
    for &i in &plan.edges {
        if let Ok(plan) = super::classify::classify(&manifest.edges[i], build) {
            dirs.extend(plan.search_dirs);
        }
    }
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
        dirs,
        searched,
    })
}

// Every portable compile that carries a proof must have had its search
// validated in this build; its directories are recorded once none of them
// changed in the last two seconds. Compiles without a proof (their probe
// fails) keep the depfile check here too.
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
            absent.extend(
                missing
                    .iter()
                    .map(|m| Path::new(m).parent().map(Path::to_path_buf)),
            );
            listed.extend(directories.iter().map(PathBuf::from));
        } else if !cover.outputs.contains(output) {
            return None;
        }
    }
    let mut dirs = guard::search_directories(&cover.missing, &cover.headers, &roots)?;
    dirs.extend(absent.into_iter().collect::<Option<Vec<_>>>()?);
    dirs.extend(listed);
    let mut stamps = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let stamp = Stamp::of_dir(&dir)?;
        if stamp.is_some_and(|s| now - s.mtime_ns < RACY_NS || now - s.ctime_ns < RACY_NS) {
            cover.racy.set(true);
            return None;
        }
        stamps.push((dir, stamp));
    }
    Some((stamps, read))
}

type Searched = (Vec<(PathBuf, Option<Stamp>)>, Vec<PathBuf>);

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Experimental: CMake C/C++ projects (docs/decisions/0003-cmake-adapter.md). CMake
//! configures with the Ninja generator; Mitts reads `build.ninja` and runs the graph
//! itself, taking compiles, static libraries and links from the shared cache.

mod binary;
pub mod cache;
pub mod classify;
pub mod configure;
pub mod depfile;
mod diagnostics;
mod direct;
pub mod exec;
pub mod freshness;
pub mod graph;
pub mod hasher;
mod header_search;
pub mod job;
mod linker;
mod local;
pub mod ninja;
pub mod ninja_mode;
mod noop;
mod packed;
mod portable;
mod preprocess;
mod probes;
mod remote;
pub mod state;
mod system_memo;
mod textkey;
pub mod toolchain;
mod trace;

use crate::core::action_cache::ActionCache;
use crate::core::cache_root;
use crate::core::cas::ContentAddressedStore;
use crate::core::lock::FileLock;
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct CmakeBuildOptions {
    pub source_dir: Option<PathBuf>,
    pub build_dir: Option<PathBuf>,
    pub targets: Vec<String>,
    pub cache_dir: Option<PathBuf>,
    pub no_cache: bool,
    pub portable: bool,
    /// Skip the text index but keep the ordinary compile and depfile cache.
    pub single_pass: bool,
    pub mitts_link: bool,
    pub verbose: u8,
    /// Arguments for the first configure (`-DCMAKE_BUILD_TYPE=Release`, ...).
    pub configure_args: Vec<String>,
}

/// Builds the project; the exit code (0 when every edge succeeded).
pub fn build(options: &CmakeBuildOptions) -> Result<i32> {
    if !cfg!(target_os = "linux") {
        bail!("`mitts cmake build` is experimental and Linux-only for now");
    }
    let cwd = std::env::current_dir()?;
    let source = cwd.join(options.source_dir.clone().unwrap_or_else(|| ".".into()));
    let build = cwd.join(options.build_dir.clone().unwrap_or_else(|| "build".into()));
    // Two first builds must not both run configure or replace the Ninja stub.
    // CMake's try_compile children have their own scratch build directories.
    let _lock = lock_directory(&build)?;
    let mut args = options.configure_args.clone();
    if options.mitts_link && !build.join("build.ninja").is_file() {
        // CMake 4 and Wefti can request GNU ld depfiles. Mitts Link cannot emit
        // these. Keep an explicit project/user override and diagnose it at link.
        args.insert(0, "-DCMAKE_LINK_DEPENDS_USE_LINKER=FALSE".into());
    }
    configure::ensure_configured(&source, &build, &args, options.verbose)?;
    build_locked(&build.canonicalize()?, options)
}

fn lock_directory(build: &std::path::Path) -> Result<FileLock> {
    FileLock::acquire_exclusive(&build.join(".mitts").join("build.lock"))
        .context("failed to lock the build directory")
}

/// Builds an already configured directory (`options.source_dir` and the configure
/// arguments are not used).
pub fn build_directory(build: &std::path::Path, options: &CmakeBuildOptions) -> Result<i32> {
    let _lock = lock_directory(build)?;
    build_locked(build, options)
}

fn build_locked(build: &std::path::Path, options: &CmakeBuildOptions) -> Result<i32> {
    if options.single_pass && (options.portable || options.no_cache) {
        bail!("--single-pass requires caching and cannot be combined with --portable");
    }
    let started = Instant::now();
    let build = build.to_path_buf();

    let jobs = crate::core::jobs::limit()?;
    let mut partial = match noop::check(&build, options) {
        noop::Verdict::Unchanged(count) => {
            if options.verbose > 0 {
                eprintln!("      no input changed since the last build");
            }
            eprintln!(
                "    Finished cmake build in {:.2}s (0 ran, 0 from cache, {count} up to date)",
                started.elapsed().as_secs_f64()
            );
            return Ok(0);
        }
        noop::Verdict::Changed { paths, searched } => Some((paths, searched)),
        noop::Verdict::Unknown => None,
    };
    noop::forget_stale(&build);
    let mut manifest = ninja::load(&build, "build.ninja")?;
    let local = (partial.is_none() && !remote::writing() && noop::settled(&build))
        .then(|| local::check(&build, options, &manifest, jobs))
        .flatten();
    if let Some(count) = local {
        if options.verbose > 0 {
            eprintln!("      local plan verified");
        }
        eprintln!(
            "    Finished cmake build in {:.2}s (0 ran, 0 from cache, {count} up to date)",
            started.elapsed().as_secs_f64()
        );
        return Ok(0);
    }
    let store = if options.no_cache {
        None
    } else {
        let root = cache_root::resolve(options.cache_dir.as_deref());
        Some(cache::Store {
            mirror: remote::Mirror::default(),
            single_pass: options.single_pass,
            cas: ContentAddressedStore::new(root.join(cache_root::CAS_DIR))?,
            ac: ActionCache::new(root.join(cache_root::ACTION_CACHE_DIR))?,
        })
    };
    let mut state = state::State::load(&build);
    let seed = store
        .as_ref()
        .filter(|_| {
            options.portable
                && state.edges.is_empty()
                && state.memo.is_empty()
                && state.searches.is_empty()
        })
        .and_then(|s| system_memo::location(s.cas.root()));
    if let Some(file) = &seed {
        system_memo::seed(file, &mut state);
    }
    let mut hasher = hasher::Hasher::with_memo(std::mem::take(&mut state.memo));
    hasher.probes = probes::Probes::load(std::mem::take(&mut state.searches));
    let mut counts = exec::Counts::default();
    // CMake's own rule re-runs configure when a CMakeLists.txt changed; then read again.
    if manifest
        .edges
        .iter()
        .any(|e| e.generator && e.outputs.iter().any(|o| o == "build.ninja"))
    {
        let report = run_targets(
            &manifest,
            &build,
            &["build.ninja".into()],
            &store,
            &hasher,
            &state,
            false,
            false,
            jobs,
            options.verbose,
            &HashSet::new(),
        )?;
        let regenerated = report.counts.ran > 0;
        add(&mut counts, report.counts);
        state.edges.extend(report.records);
        if report.counts.failed > 0 {
            finish(&mut state, hasher, &build)?;
            return Ok(1);
        }
        if regenerated {
            manifest = ninja::load(&build, "build.ninja")?;
            partial = None;
        }
    }
    let targets = graph::targets(&manifest, &options.targets);
    hasher.local.enabled = local::eligible(options, &manifest);
    let trusted = partial
        .as_ref()
        .map(|(paths, _)| noop::trusted(&build, &manifest, &state, &targets, paths))
        .unwrap_or_default();
    if options.verbose > 0 && !trusted.is_empty() {
        eprintln!(
            "      {} edges unaffected by the changed files",
            trusted.len()
        );
    }
    let report = run_targets(
        &manifest,
        &build,
        &targets,
        &store,
        &hasher,
        &state,
        options.portable,
        options.mitts_link,
        jobs,
        options.verbose,
        &trusted,
    )?;
    state.edges.extend(report.records);
    add(&mut counts, report.counts);
    let collector = std::mem::take(&mut hasher.local);
    let mut cover = collector.cover();
    cover.carried = partial.map(|(_, searched)| searched).unwrap_or_default();
    cover.trusted = trusted;
    let seen = hasher.seen();
    if state.legacy()
        || counts.ran > 0
        || counts.restored > 0
        || counts.failed > 0
        || hasher.changed()
    {
        finish(&mut state, hasher, &build)?;
        if let Some(file) = seed.filter(|_| counts.failed == 0) {
            system_memo::save(&file, &state);
        }
    } else {
        state.searches = std::mem::take(&mut hasher.probes).finish();
        state.memo = hasher.into_memo();
    }
    let total = counts.ran + counts.restored + counts.up_to_date;
    let complete = store
        .as_ref()
        .is_none_or(|s| s.mirror.finished(options.verbose));
    let snapshot = if counts.failed == 0 && complete {
        noop::save(&build, options, &manifest, &state, seen, cover, total)
    } else {
        noop::discard(&build);
        false
    };
    // The local plan answers only builds the stamp snapshot cannot.
    if counts.failed == 0 && collector.enabled && !snapshot {
        local::save(&build, &mut state, collector, &manifest, options);
    }
    let status = if counts.failed > 0 {
        "Failed"
    } else {
        "Finished"
    };
    eprintln!(
        "{status:>12} cmake build in {:.2}s ({} ran, {} from cache, {} up to date)",
        started.elapsed().as_secs_f64(),
        counts.ran,
        counts.restored,
        counts.up_to_date
    );
    Ok(i32::from(counts.failed > 0))
}

#[allow(clippy::too_many_arguments)]
fn run_targets(
    manifest: &ninja::Manifest,
    build: &std::path::Path,
    targets: &[String],
    store: &Option<cache::Store>,
    hasher: &hasher::Hasher,
    state: &state::State,
    portable: bool,
    mitts_link: bool,
    jobs: usize,
    verbose: u8,
    trusted: &HashSet<String>,
) -> Result<exec::Report> {
    let producers = graph::producers(manifest)?;
    let plan = graph::plan(manifest, &producers, targets, build)?;
    let linker = if mitts_link {
        linker::Selection::prepare(manifest, &plan, verbose, hasher)?
    } else {
        None
    };
    let shared = job::Shared {
        roots: portable.then(|| portable::Roots::load(build)).transpose()?,
        linker: linker.as_ref(),
        manifest,
        producers: &producers,
        build_dir: build,
        store: store.as_ref(),
        hasher,
        previous: &state.edges,
        console: false,
        trusted,
    };
    Ok(exec::run(&shared, &plan, jobs, verbose))
}

fn add(total: &mut exec::Counts, more: exec::Counts) {
    total.ran += more.ran;
    total.restored += more.restored;
    total.up_to_date += more.up_to_date;
    total.failed += more.failed;
}

fn finish(
    state: &mut state::State,
    mut hasher: hasher::Hasher,
    build: &std::path::Path,
) -> Result<()> {
    state.searches = std::mem::take(&mut hasher.probes).finish();
    state.memo = hasher.into_memo();
    state.save(build)
}

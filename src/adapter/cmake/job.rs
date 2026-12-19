/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One edge of the build: skip it when nothing it depends on changed, restore it from the
//! cache when the store has its key, otherwise run its command and publish the result.

use super::cache::{self, Store};
use super::classify::{self, Cacheable, Kind};
use super::hasher::Hasher;
use super::ninja::{Edge, Manifest};
use super::state::{output_stamps, outputs_intact, EdgeRecord};
use super::{depfile, freshness};
use crate::core::hash::Sha256;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};

/// What happened to an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    Preprocessed,
    Portable,
    Direct,
    Restored,
    Ran,
    Failed,
}

pub struct Done {
    pub outcome: Outcome,
    pub record: Option<EdgeRecord>,
    /// Compiler output (warnings) or the failure report.
    pub log: String,
    /// Why a compile, archive or link ran uncached, with `-v`.
    pub uncached: Option<String>,
}

pub struct Shared<'a> {
    pub roots: Option<super::portable::Roots>,
    pub linker: Option<&'a super::linker::Selection>,
    pub manifest: &'a Manifest,
    pub producers: &'a HashMap<String, usize>,
    pub build_dir: &'a Path,
    pub store: Option<&'a Store>,
    pub hasher: &'a Hasher,
    pub previous: &'a HashMap<String, EdgeRecord>,
    pub console: bool,
    /// First outputs of edges the stamp snapshot shows cannot have changed:
    /// none of their files, nor any file upstream of them, moved.
    pub trusted: &'a HashSet<String>,
}

impl Shared<'_> {
    pub fn effective_edge(&self, index: usize) -> &Edge {
        self.linker
            .and_then(|s| s.commands.get(&index))
            .unwrap_or(&self.manifest.edges[index])
    }
}

pub fn command_digest(edge: &Edge) -> String {
    Sha256::digest(format!("{}\n{}", edge.command, edge.rspfile_content).as_bytes())
}

pub(super) fn classify_plan(shared: &Shared<'_>, index: usize) -> Result<Cacheable, String> {
    let mut plan = classify::classify(&shared.manifest.edges[index], shared.build_dir)?;
    // Exclude undeclared outputs of other edges, such as a soname symlink
    // created after the first link.
    plan.named_files.retain(|f| {
        !shared
            .producers
            .contains_key(&super::ninja::canonicalize(f))
    });
    plan.portable = plan.kind == Kind::Archive
        && shared
            .roots
            .as_ref()
            .is_some_and(|roots| roots.archive_is_portable(&shared.manifest.edges[index]));
    Ok(plan)
}

pub fn process(shared: &Shared<'_>, index: usize) -> Done {
    if shared
        .trusted
        .contains(&shared.manifest.edges[index].outputs[0])
    {
        return done(Outcome::UpToDate, None, String::new());
    }
    let plan = classify_plan(shared, index);
    let edge = shared.effective_edge(index);
    let previous = shared.previous.get(&edge.outputs[0]);
    let mapped = shared.roots.as_ref().and_then(|roots| roots.apply(edge));
    let edge = mapped.as_ref().unwrap_or(edge);
    let base = plan
        .as_ref()
        .ok()
        .and_then(|p| cache::base_key(edge, p, shared.build_dir, shared.hasher).map(|b| (p, b)));
    let reason = match (&plan, &base) {
        (Err(why), _) if classify::edge_kind(edge) != Kind::Other => Some(why.clone()),
        (Ok(_), None) => Some("an input cannot be hashed".to_string()),
        _ => None,
    };
    let mut done = match &base {
        Some((plan, base)) => cached_edge(shared, edge, plan, base, previous),
        None => plain_edge(shared, edge, previous),
    };
    done.uncached = reason;
    done
}

fn cached_edge(
    shared: &Shared<'_>,
    edge: &Edge,
    plan: &Cacheable,
    base: &str,
    previous: Option<&EdgeRecord>,
) -> Done {
    let dir = shared.build_dir;
    let command = command_digest(edge);
    if super::preprocess::clock::intact(shared, edge, previous, base, &command).is_some() {
        return done(Outcome::UpToDate, None, String::new());
    }
    let portable = shared
        .roots
        .as_ref()
        .filter(|roots| plan.kind == Kind::Compile && roots.arguments(edge).is_some());
    let direct = portable.and_then(|_| super::direct::lookup(shared, edge));
    // A depfile alone cannot prove that a higher-priority header is still absent.
    // A portable compile whose probe failed has no proof and will fail again:
    // it keeps the depfile check, as without --portable, instead of rerunning.
    let checked = portable.is_none()
        || direct.is_some()
        || previous.is_some_and(|r| r.command == command && r.preprocessed.is_none());
    // Up to date: same key as last time and the outputs untouched since.
    if let Some(record) = previous.filter(|r| {
        checked
            && r.command == command
            && direct.as_ref().is_none_or(|p| {
                r.preprocessed
                    .as_ref()
                    .is_some_and(|proof| proof.text == p.probe.text && r.discovered == p.inputs)
            })
    }) {
        let key_now = if direct.is_some() {
            Some(cache::key_from(base, &record.discovered))
        } else if plan.kind == Kind::Compile {
            cache::still_matches(&record.discovered, dir, shared.hasher)
                .then(|| cache::key_from(base, &record.discovered))
        } else {
            Some(base.to_string())
        };
        let outputs_intact = outputs_intact(dir, &record.outputs, &edge.outputs);
        if key_now.is_some() && key_now == record.key && outputs_intact {
            return done(Outcome::UpToDate, None, String::new());
        }
    }
    if let Some(store) = shared.store.filter(|_| portable.is_none()) {
        if let Some((key, entry, discovered)) =
            cache::lookup(store, plan.kind, base, dir, shared.hasher)
        {
            if cache::restore(store, &entry, dir, shared.hasher).is_ok() {
                let record = output_stamps(dir, &edge.outputs).map(|outputs| EdgeRecord {
                    preprocessed: None,
                    compile_us: previous.and_then(|r| r.compile_us),
                    command,
                    key: Some(key),
                    discovered,
                    outputs,
                    input_time: None,
                });
                return done(Outcome::Restored, record, entry.stdout);
            }
        }
    }
    if let Some(verified) = direct {
        if let Some((record, log)) = super::portable::restore(
            shared,
            edge,
            &verified.probe,
            base,
            Some((verified.key, verified.inputs)),
        ) {
            return done(Outcome::Direct, Some(record), log);
        }
    }
    let matching = previous.filter(|r| r.command == command);
    // Without --portable every key the probe could find sits under this base.
    // An edge never built with this base anywhere cannot hit: it compiles at
    // once and preprocesses alongside, only to store the result by its text.
    // A previous build of this output, even with other include options, can
    // have stored the same text.
    // With --portable, another checkout that built this command traced it and
    // left a search manifest under its index; without one nothing can hit.
    let manifest = |key: &str| {
        shared
            .store
            .is_some_and(|s| s.ac.get_manifest(key).ok().flatten().is_some())
    };
    let known = || {
        previous.is_some()
            || manifest(base)
            || portable.is_some_and(|_| {
                super::direct::index(shared, edge).is_none_or(|index| manifest(&index))
            })
    };
    let wants = plan.kind == Kind::Compile && shared.store.is_some();
    let alongside = wants && !known();
    let probe = if wants && !alongside {
        super::preprocess::probe(edge, shared, matching)
    } else {
        None
    };
    if let (Some(probe), Some(record)) = (&probe, matching) {
        if let Some((updated, log)) = probe.reuse(record, edge, base, shared) {
            // Remember the new header content for a future clean build. The
            // previous depfile is valid because the input paths are identical.
            if portable.is_some() {
                if let Some(proof) = &updated.preprocessed {
                    super::portable::publish(
                        shared,
                        edge,
                        probe,
                        Some(proof),
                        &log,
                        &updated.discovered,
                    );
                }
            } else if let (Some(store), Some(key)) = (shared.store, updated.key.as_deref()) {
                if let Err(error) =
                    cache::publish(store, edge, base, key, &updated.discovered, "", dir)
                {
                    eprintln!("warning: not cached: {error:#}");
                }
            }
            return done(Outcome::Preprocessed, Some(updated), log);
        }
    }
    let bases = || {
        Some(super::textkey::Bases {
            full: base,
            text: cache::text_base(edge, plan, dir, shared.hasher)?,
        })
    };
    if let (Some(probe), Some(bases)) = (&probe, probe.as_ref().and_then(|_| bases())) {
        let compile_us = previous.and_then(|r| r.compile_us);
        let hit = super::textkey::restore(shared, edge, &bases, probe, command.clone(), compile_us);
        if let Some(mut hit) = hit {
            if portable.is_some() {
                // The trace that found it also keeps it fresh locally.
                hit.record.preprocessed = super::preprocess::clock::remember(
                    shared,
                    edge,
                    probe,
                    &hit.log,
                    &hit.record.discovered,
                );
            }
            return done(Outcome::Restored, Some(hit.record), hit.log);
        }
    }
    if let Some(probe) = &probe {
        if let Some((record, log)) = super::portable::restore(shared, edge, probe, base, None) {
            if let Some(roots) = &shared.roots {
                if let Some(key) = roots.key(shared, probe, &record.discovered, edge) {
                    super::direct::record(shared, edge, probe, &record.discovered, &key);
                }
            }
            return done(Outcome::Portable, Some(record), log);
        }
    }
    let started = std::time::Instant::now();
    let (ok, log, probe) = if alongside {
        std::thread::scope(|scope| {
            let early = scope.spawn(|| super::preprocess::probe(edge, shared, None));
            let (ok, log) = run(shared, edge);
            (ok, log, early.join().ok().flatten())
        })
    } else {
        let (ok, log) = run(shared, edge);
        (ok, log, probe)
    };
    let compile_us = (plan.kind == Kind::Compile).then(|| started.elapsed().as_micros() as u64);
    if !ok {
        return done(Outcome::Failed, None, log);
    }
    let discovered = match read_depfile(dir, edge) {
        Ok(found) => found,
        Err(message) => return done(Outcome::Ran, None, format!("{log}{message}\n")),
    };
    let keyed = if plan.kind == Kind::Compile {
        cache::result_key(base, &discovered, dir, shared.hasher)
    } else {
        Some((base.to_string(), Vec::new()))
    };
    let Some((key, hashed)) = keyed else {
        return done(Outcome::Ran, None, log);
    };
    // Portable compiles never consult the header-hash manifest: a depfile
    // cannot show a new shadowing header. Their text key, which needs the
    // traced probe, still lets this checkout reuse objects it cannot share.
    if let Some(store) = shared.store {
        match cache::publish(store, edge, base, &key, &hashed, &log, dir) {
            Ok(entry) => {
                if let (Some(probe), Some(bases)) = (&probe, bases()) {
                    super::textkey::publish(store, &entry, &bases, probe, dir, shared.hasher);
                }
            }
            Err(error) => eprintln!("warning: not cached: {error:#}"),
        }
    }
    let mut preprocessed = probe
        .as_ref()
        .filter(|p| log.is_empty() || p.portable.is_some())
        .and_then(|p| super::preprocess::clock::remember(shared, edge, p, &log, &hashed));
    if let Some(proof) = &mut preprocessed {
        proof.diagnostics = !log.is_empty();
    }
    let record = output_stamps(dir, &edge.outputs).map(|outputs| EdgeRecord {
        preprocessed,
        compile_us,
        command,
        key: Some(key),
        discovered: hashed,
        outputs,
        input_time: None,
    });
    done(Outcome::Ran, record, log)
}

fn plain_edge(shared: &Shared<'_>, edge: &Edge, previous: Option<&EdgeRecord>) -> Done {
    let dir = shared.build_dir;
    let command = command_digest(edge);
    if !freshness::dirty(
        shared.manifest,
        shared.producers,
        dir,
        edge,
        previous,
        &command,
    ) {
        return done(Outcome::UpToDate, None, String::new());
    }
    // A launcher reports its headers only after compilation. Comparing their
    // timestamps with the source alone reruns every compile with a newer header.
    // Bound the cutoff by the start so edits made during the command stay dirty.
    let started = std::time::SystemTime::now();
    let input_time = if edge.depfile.is_empty() {
        freshness::newest_input(shared.manifest, shared.producers, dir, edge, None)
            .map(freshness::nanos)
    } else {
        Some(freshness::nanos(started))
    };
    let (ok, log) = run(shared, edge);
    if !ok {
        return done(Outcome::Failed, None, log);
    }
    let discovered = match read_depfile(dir, edge) {
        Ok(paths) => paths,
        Err(message) => return done(Outcome::Ran, None, format!("{log}{message}\n")),
    };
    // Outputs a command did not write (restat-style generators) keep no stamp.
    let outputs = edge
        .outputs
        .iter()
        .filter_map(|o| super::hasher::Stamp::of(&dir.join(o)).map(|s| (o.clone(), s)))
        .collect();
    let record = EdgeRecord {
        preprocessed: None,
        compile_us: None,
        command,
        key: None,
        discovered: discovered.into_iter().map(|p| (p, String::new())).collect(),
        outputs,
        input_time,
    };
    done(Outcome::Ran, Some(record), log)
}

fn done(outcome: Outcome, record: Option<EdgeRecord>, log: String) -> Done {
    Done {
        outcome,
        record,
        log,
        uncached: None,
    }
}

fn read_depfile(dir: &Path, edge: &Edge) -> Result<Vec<String>, String> {
    if edge.depfile.is_empty() {
        return Ok(Vec::new());
    }
    let file = dir.join(&edge.depfile);
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("depfile {} not readable: {e}", file.display()))?;
    let found = depfile::prerequisites(&text).map_err(|e| format!("{e:#}"))?;
    Ok(found
        .into_iter()
        .map(|p| super::ninja::canonicalize(&p))
        .collect())
}

/// Runs the command in the build directory with stderr merged into stdout, as Ninja does.
fn run(shared: &Shared<'_>, edge: &Edge) -> (bool, String) {
    let dir = shared.build_dir;
    let mut command = Command::new("/bin/sh");
    command.current_dir(dir).stdin(Stdio::null());
    let kind = classify::edge_kind(edge);
    if let Some(linker) = shared.linker.filter(|_| kind == Kind::Link) {
        if let Err(error) = linker.configure(&mut command) {
            return (false, format!("{error}\n"));
        }
    }
    // A compile, archive or link output may be a link to a read-only store object after a
    // restore: the tool must write a new file, never into the store.
    let replace = kind != Kind::Other;
    for output in &edge.outputs {
        let path = dir.join(output);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if replace && path.is_file() {
            shared.hasher.forget(&path);
            let _ = std::fs::remove_file(&path);
        }
    }
    if !edge.depfile.is_empty() {
        let _ = std::fs::remove_file(dir.join(&edge.depfile));
    }
    if !edge.rspfile.is_empty() {
        if let Err(e) = std::fs::write(dir.join(&edge.rspfile), &edge.rspfile_content) {
            return (false, format!("failed to write {}: {e}\n", edge.rspfile));
        }
    }
    let console = edge.pool == "console";
    if console || shared.console {
        command.arg("-c").arg(&edge.command);
        let status = command.status();
        let ok = status.as_ref().is_ok_and(|s| s.success());
        return (ok, failure(edge, ok, String::new(), status.err()));
    }
    command
        .arg("-c")
        .arg(format!("exec 2>&1\n{}", edge.command));
    let output = command.output();
    let (ok, text) = match &output {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(_) => (false, String::new()),
    };
    if ok && !edge.rspfile.is_empty() {
        let _ = std::fs::remove_file(dir.join(&edge.rspfile));
    }
    (ok, failure(edge, ok, text, output.err()))
}

fn failure(edge: &Edge, ok: bool, text: String, error: Option<std::io::Error>) -> String {
    if ok {
        return text;
    }
    let mut report = format!("FAILED: {}\n{}\n", edge.outputs.join(" "), edge.command);
    if let Some(error) = error {
        report.push_str(&format!("could not start /bin/sh: {error}\n"));
    }
    report.push_str(&text);
    report
}

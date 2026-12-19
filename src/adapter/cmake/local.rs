// Mitts Build — validate a completed portable CMake graph locally.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::classify::Kind;
use super::direct::Search;
use super::hasher::{Hasher, Memo, Stamp};
use super::ninja::{Edge, Manifest};
use super::state::{EdgeRecord, State};
use super::{cache, direct, freshness, graph, job, linker, portable, probes, state};
use super::{trace, CmakeBuildOptions};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(super) mod guard;
mod storage;

/// What the validated searches of one build cover, for the no-op snapshot.
#[derive(Default)]
pub(super) struct SearchCover {
    pub outputs: HashSet<String>,
    pub missing: Vec<String>,
    pub headers: Vec<String>,
    pub tools: Vec<(String, Stamp)>,
    /// Set when a searched directory was too recent to record.
    pub racy: std::cell::Cell<bool>,
    /// Edges this build trusted from the previous snapshot without a check,
    /// and that snapshot's searched directories, which still cover them.
    pub trusted: HashSet<String>,
    pub carried: Vec<PathBuf>,
}

#[derive(Debug)]
struct Observation {
    index: String,
    search: Search,
    inputs: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub(super) struct Collector {
    pub enabled: bool,
    found: Mutex<HashMap<String, Observation>>,
}

impl Collector {
    // Only a validated search can supply negative dependencies. In particular,
    // a depfile or an untraced adaptive edit is insufficient.
    pub fn note(&self, edge: &Edge, index: String, search: Search, inputs: &[(String, String)]) {
        if !self.enabled {
            return;
        }
        if let Ok(mut found) = self.found.lock() {
            found.insert(
                edge.outputs[0].clone(),
                Observation {
                    index,
                    search,
                    inputs: inputs.to_vec(),
                },
            );
        }
    }

    pub fn cover(&self) -> SearchCover {
        let mut cover = SearchCover::default();
        let Ok(found) = self.found.lock() else {
            return cover;
        };
        for (output, obs) in found.iter() {
            cover.outputs.insert(output.clone());
            cover.missing.extend(obs.search.missing.iter().cloned());
            cover.headers.extend(obs.search.headers.iter().cloned());
            cover
                .tools
                .extend(obs.search.tools.iter().map(|(p, s)| (p.clone(), *s)));
        }
        cover.missing.sort_unstable();
        cover.missing.dedup();
        cover.headers.sort_unstable();
        cover.headers.dedup();
        cover
    }
}

#[derive(Serialize, Deserialize)]
struct Unit {
    key: String,
    outputs: Vec<(String, Stamp)>,
    compile: Option<(String, Vec<u32>)>,
}

#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    units: HashMap<String, Unit>,
    files: Vec<(String, String)>,
    canonical: HashSet<String>,
    search: Search,
    generator: Option<EdgeRecord>,
    memo: HashMap<PathBuf, Memo>,
    searches: HashMap<PathBuf, probes::Search>,
    #[serde(default)]
    guard: Option<guard::Guard>,
}

impl Snapshot {
    // Number each input file once; every unit must agree on its hash.
    fn intern(
        &mut self,
        ids: &mut HashMap<String, u32>,
        inputs: &[(String, String)],
    ) -> Option<Vec<u32>> {
        let mut refs = Vec::with_capacity(inputs.len());
        for (path, hash) in inputs {
            let id = match ids.get(path) {
                Some(&id) => id,
                None => {
                    let id = u32::try_from(self.files.len()).ok()?;
                    ids.insert(path.clone(), id);
                    self.files.push((path.clone(), hash.clone()));
                    id
                }
            };
            if self.files[id as usize].1 != *hash {
                return None;
            }
            refs.push(id);
        }
        Some(refs)
    }

    // `plain` names compiles that portable mode never maps. The regular path
    // accepts them from their depfile hashes alone, and so does the snapshot;
    // their index stays empty so a later mapping invalidates the unit.
    fn collect(state: &State, collector: Collector, plain: &HashSet<String>) -> Option<Self> {
        let mut found = collector.found.into_inner().ok()?;
        if found.is_empty() {
            return None;
        }
        let mut ids = HashMap::new();
        let mut out = Self {
            generator: state.edges.get("build.ninja").cloned(),
            ..Self::default()
        };
        for (name, record) in &state.edges {
            let Some(key) = record.key.as_ref() else {
                continue;
            };
            let compile = if let Some(obs) = found.remove(name) {
                if record.preprocessed.as_ref()?.text != obs.search.digest
                    || obs.inputs != record.discovered
                {
                    return None;
                }
                let refs = out.intern(&mut ids, &obs.inputs)?;
                let search = obs.search;
                for header in search.headers {
                    if !header.starts_with("external:") {
                        out.canonical.insert(header);
                    }
                }
                out.search.missing.extend(search.missing);
                out.search.dirs.extend(search.dirs);
                for (tool, stamp) in search.tools {
                    if out
                        .search
                        .tools
                        .insert(tool, stamp)
                        .is_some_and(|s| s != stamp)
                    {
                        return None;
                    }
                }
                Some((obs.index, refs))
            } else if record.preprocessed.is_none() && record.discovered.is_empty() {
                None
            } else if plain.contains(name) {
                Some((String::new(), out.intern(&mut ids, &record.discovered)?))
            } else {
                continue;
            };
            out.units.insert(
                name.clone(),
                Unit {
                    key: key.clone(),
                    outputs: record.outputs.clone(),
                    compile,
                },
            );
        }
        for list in [&mut out.search.missing, &mut out.search.dirs] {
            list.sort_unstable();
            list.dedup();
        }
        (!out.files.is_empty()).then_some(out)
    }

    // Some(true): valid, but the directory guard did not hold and should be
    // recorded again.
    fn inputs(&self, shared: &job::Shared<'_>) -> Option<bool> {
        let roots = shared.roots.as_ref()?;
        let started = freshness::nanos(std::time::SystemTime::now());
        let guarded = guard::holds(self, roots);
        if !guarded {
            guard::full_check(self, roots)?;
        }
        for (name, expected) in &self.files {
            let path = Path::new(name);
            if shared.hasher.hash(path)? != *expected {
                return None;
            }
            let stamp = Stamp::of(path)?;
            if stamp.mtime_ns >= started || stamp.ctime_ns >= started {
                return None;
            }
        }
        Some(!guarded)
    }

    // Every edge's key is independent of the others; spread them over the
    // job budget. Any mismatch rejects the whole plan.
    fn actions(&self, shared: &job::Shared<'_>, plan: &graph::Plan, jobs: usize) -> Option<usize> {
        let chunk = plan.edges.len().div_ceil(jobs.clamp(1, 16)).max(32);
        std::thread::scope(|scope| {
            let workers: Vec<_> = plan
                .edges
                .chunks(chunk)
                .map(|part| scope.spawn(move || self.count(shared, part)))
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().ok().flatten())
                .sum::<Option<usize>>()
        })
    }

    fn count(&self, shared: &job::Shared<'_>, edges: &[usize]) -> Option<usize> {
        let roots = shared.roots.as_ref()?;
        let mut count = 0;
        for &i in edges {
            let edge = shared.effective_edge(i);
            if edge.is_phony() {
                continue;
            }
            let unit = self.units.get(edge.outputs.first()?)?;
            if !state::outputs_intact(shared.build_dir, &unit.outputs, &edge.outputs) {
                return None;
            }
            let spec = job::classify_plan(shared, i).ok()?;
            let mapped = roots.apply(edge);
            let edge = mapped.as_ref().unwrap_or(edge);
            let base = cache::base_key(edge, &spec, shared.build_dir, shared.hasher)?;
            let key = match (&unit.compile, spec.kind) {
                (Some((index, refs)), Kind::Compile) => {
                    let valid = if index.is_empty() {
                        mapped.is_none()
                    } else {
                        mapped.is_some() && direct::index(shared, edge)? == *index
                    };
                    if !valid {
                        return None;
                    }
                    let inputs = refs.iter().map(|&id| self.files.get(id as usize));
                    cache::key_from_refs(&base, inputs.collect::<Option<Vec<_>>>()?)
                }
                (None, Kind::Archive | Kind::Link) => base,
                _ => return None,
            };
            if key != unit.key {
                return None;
            }
            count += 1;
        }
        Some(count)
    }
}

// CMake may need to discover new source files before the selected graph
// even exists. Such builds must use the regular generator path.
pub(super) fn eligible(opts: &CmakeBuildOptions, manifest: &Manifest) -> bool {
    opts.portable
        && !opts.no_cache
        && trace::enabled()
        && !manifest.edges.iter().any(|e| e.rule == "VERIFY_GLOBS")
}

pub(super) fn check(
    build: &Path,
    opts: &CmakeBuildOptions,
    manifest: &Manifest,
    jobs: usize,
) -> Option<usize> {
    if !eligible(opts, manifest) {
        return None;
    }
    let producers = graph::producers(manifest).ok()?;
    let mut local = storage::load(build)?;
    let mut count = 0;
    if manifest
        .edges
        .iter()
        .any(|e| e.generator && e.outputs.iter().any(|o| o == "build.ninja"))
    {
        let regen = graph::plan(manifest, &producers, &["build.ninja".into()], build).ok()?;
        for i in regen.edges {
            let edge = &manifest.edges[i];
            if edge.is_phony() {
                continue;
            }
            if !edge.generator
                || edge.outputs.first()?.as_str() != "build.ninja"
                || freshness::dirty(
                    manifest,
                    &producers,
                    build,
                    edge,
                    local.generator.as_ref(),
                    "",
                )
            {
                return None;
            }
            count += 1;
        }
    }
    let targets = graph::targets(manifest, &opts.targets);
    let plan = graph::plan(manifest, &producers, &targets, build).ok()?;
    let mut hasher = Hasher::with_memo(std::mem::take(&mut local.memo));
    hasher.probes = probes::Probes::load(std::mem::take(&mut local.searches));
    let linker = if opts.mitts_link {
        linker::Selection::prepare(manifest, &plan, 0, &hasher).ok()?
    } else {
        None
    };
    let shared = job::Shared {
        roots: Some(portable::Roots::load(build).ok()?),
        linker: linker.as_ref(),
        manifest,
        producers: &producers,
        build_dir: build,
        store: None,
        hasher: &hasher,
        previous: &HashMap::new(),
        console: false,
        trusted: &HashSet::new(),
    };
    // Header checks and command/tool identity checks are independent.
    // Nothing can execute until both agree on the complete requested plan.
    let (reseal, actions) = if jobs > 1 && local.files.len() >= 64 {
        std::thread::scope(|scope| {
            let inputs = std::thread::Builder::new()
                .spawn_scoped(scope, || local.inputs(&shared))
                .ok()?;
            let actions = local.actions(&shared, &plan, jobs - 1);
            Some((inputs.join().ok()??, actions?))
        })?
    } else {
        (local.inputs(&shared)?, local.actions(&shared, &plan, jobs)?)
    };
    // The full check passed, typically on the first no-op after a build that
    // touched these directories. Record the guard and any new tool answers.
    let roots = shared.roots;
    if opts.verbose > 0 && !reseal {
        eprintln!("      directory guard held");
    }
    if reseal || hasher.probes.changed() {
        if let Some(roots) = &roots {
            guard::seal(&mut local, roots);
        }
        local.searches = std::mem::take(&mut hasher.probes).finish();
        local.memo = hasher.into_memo();
        storage::write(build, &local);
    }
    Some(count + actions)
}

pub(super) fn save(
    build: &Path,
    state: &mut State,
    collector: Collector,
    manifest: &Manifest,
    opts: &CmakeBuildOptions,
) -> Option<()> {
    let producers = graph::producers(manifest).ok()?;
    if producers.contains_key("build.ninja") {
        let regen = graph::plan(manifest, &producers, &["build.ninja".into()], build).ok()?;
        for i in regen.edges {
            let edge = &manifest.edges[i];
            if !edge.is_phony() && (!edge.generator || edge.outputs.first()? != "build.ninja") {
                return None;
            }
        }
    }
    let targets = graph::targets(manifest, &opts.targets);
    let plan = graph::plan(manifest, &producers, &targets, build).ok()?;
    let roots = portable::Roots::load(build).ok()?;
    let plain: HashSet<String> = plan
        .edges
        .iter()
        .map(|&i| &manifest.edges[i])
        .filter(|e| super::classify::edge_kind(e) == Kind::Compile && roots.apply(e).is_none())
        .filter_map(|e| e.outputs.first().cloned())
        .collect();
    let mut snapshot = Snapshot::collect(state, collector, &plain)?;
    for &i in &plan.edges {
        let edge = &manifest.edges[i];
        if !edge.is_phony() && !snapshot.units.contains_key(edge.outputs.first()?) {
            return None;
        }
    }
    guard::seal(&mut snapshot, &roots);
    snapshot.memo = std::mem::take(&mut state.memo);
    snapshot.searches = std::mem::take(&mut state.searches);
    storage::write(build, &snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_verification_always_uses_the_generator_path() {
        let manifest = super::super::ninja::parse_str(
            "rule VERIFY_GLOBS\n  command = cmake -P verify.cmake\n  generator = 1\n\
             build checked: VERIFY_GLOBS verify.cmake\n",
        )
        .unwrap();
        let options = CmakeBuildOptions {
            portable: true,
            ..Default::default()
        };
        assert!(!eligible(&options, &manifest));
    }
}

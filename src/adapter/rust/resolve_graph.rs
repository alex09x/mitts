/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependency graph a lockfile pins, resolved the way Cargo resolves it: every
//! requirement picks the highest non-yanked version it allows, features flow along the
//! edges, and an optional dependency enters the graph only when a feature turns it on.
//! Requirements that overlap one compatibility range share one version; incompatible
//! ones get their own. A patched package takes the place of the versions it stands for.

use anyhow::{Context, Result};
use semver::{Version, VersionReq};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::local_packages::{is_local, named_source, LocalPackages};
use super::lockfile::{CargoLock, CargoLockPackage};
use super::resolver::{ManifestDirectDep, NativeResolver};
use super::sparse_index::SparseIndexEntry;
use node::{all_features, node_offers, Node};

pub(crate) mod entries;
mod node;

type Key = (String, String);

/// A source, a package name and a requirement.
pub(crate) type Asked = (Key, String);

/// What requirements resolve to.
pub(crate) struct Graph {
    /// With every dependency entry written in full (see [`entries`]).
    pub lock: CargoLock,
    /// The entry that each request of the graph and of its roots got.
    pub answers: HashMap<Asked, String>,
}

/// Whether `version` is one that `req` takes; an empty requirement takes all.
fn accepts(req: &str, version: &str) -> bool {
    req.is_empty() || Version::parse(version).is_ok_and(|v| req_of(req).matches(&v))
}

fn req_of(req: &str) -> VersionReq {
    let clean = req.trim().trim_matches('"');
    if clean.is_empty() || clean == "*" {
        VersionReq::STAR
    } else {
        VersionReq::parse(clean).unwrap_or(VersionReq::STAR)
    }
}

/// Cargo's rule for versions that must unify: same major, or same minor below 1.0.
fn same_compat_range(a: &str, b: &str) -> bool {
    match (Version::parse(a), Version::parse(b)) {
        (Ok(a), Ok(b)) => {
            if a.major > 0 || b.major > 0 {
                a.major == b.major
            } else if a.minor > 0 || b.minor > 0 {
                a.minor == b.minor
            } else {
                a.patch == b.patch
            }
        }
        _ => false,
    }
}

/// The compatibility range a version belongs to, as a pin key: `2` for 2.x, `0.9` for
/// 0.9.x, `0.0.3` for 0.0.3. Two versions of one crate in different ranges are separate
/// nodes and must not share what a conflict taught about one of them.
fn compat_range(version: &str) -> String {
    match Version::parse(version) {
        Ok(v) if v.major > 0 => v.major.to_string(),
        Ok(v) if v.minor > 0 => format!("0.{}", v.minor),
        Ok(v) => format!("0.0.{}", v.patch),
        Err(_) => version.to_string(),
    }
}

/// What a restart learnt about one crate in one compatibility range.
#[derive(Default, Clone)]
struct Pin {
    reqs: Vec<String>,
    features: Vec<String>,
}

type PinKey = (Key, String);

/// Restart with these added to the pin of `key`.
struct Restart {
    key: PinKey,
    req: String,
    features: Vec<String>,
}

/// Whether `entry` offers every feature in `wanted`: a declared feature, or the implicit
/// feature of an optional dependency that no `dep:` entry hides. Cargo skips a version
/// that lacks a requested feature (rsa 0.10.0 dropped `sha2`, which crypto-glue asks for).
fn has_features(entry: &SparseIndexEntry, wanted: &[String]) -> bool {
    if wanted.is_empty() {
        return true;
    }
    let features = all_features(entry);
    let hidden: HashSet<&str> = features
        .values()
        .flatten()
        .filter_map(|v| v.strip_prefix("dep:"))
        .collect();
    wanted.iter().all(|f| {
        f == "default"
            || features.contains_key(f)
            || entry.deps.iter().any(|d| {
                d.optional
                    && d.kind.as_deref() != Some("dev")
                    && d.name == *f
                    && !hidden.contains(f.as_str())
            })
    })
}

/// The entries of `key` without the versions that backtracking has ruled out.
fn allowed(
    entries: &[SparseIndexEntry],
    key: &Key,
    excluded: &HashSet<(Key, String)>,
) -> Vec<SparseIndexEntry> {
    let is_excluded = |e: &&SparseIndexEntry| excluded.contains(&(key.clone(), e.vers.clone()));
    let entries = entries.iter().filter(|e| !is_excluded(e));
    entries.cloned().collect()
}

/// The version for `reqs`: a version the existing lock pins (`preferred`) when one still
/// satisfies them, even if yanked since, as Cargo keeps it; otherwise the highest
/// non-yanked one. Either way it must offer the requested `features`. With a Rust
/// `limit` (`incompatible-rust-versions = "fallback"`), a fresh pick prefers the highest
/// version whose `rust-version` fits it, and takes the highest overall when none does.
fn pick_version<'a>(
    entries: &'a [SparseIndexEntry],
    reqs: &[String],
    features: &[String],
    preferred: &[String],
    limit: Option<(u64, u64, u64)>,
) -> Option<&'a SparseIndexEntry> {
    if let Some(limit) = limit {
        let supported: Vec<SparseIndexEntry> = entries
            .iter()
            .filter(|e| {
                preferred.contains(&e.vers)
                    || super::rust_version::supported(e.rust_version.as_deref(), limit)
            })
            .cloned()
            .collect();
        if let Some(found) = pick_version(&supported, reqs, features, preferred, None) {
            return entries.iter().find(|e| e.vers == found.vers);
        }
    }
    let parsed: Vec<VersionReq> = reqs.iter().map(|r| req_of(r)).collect();
    let fits = |e: &SparseIndexEntry, v: &Version| {
        parsed.iter().all(|r| r.matches(v)) && has_features(e, features)
    };
    let mut best: Option<(&SparseIndexEntry, Version)> = None;
    for e in entries.iter().filter(|e| preferred.contains(&e.vers)) {
        let Ok(v) = Version::parse(&e.vers) else {
            continue;
        };
        if fits(e, &v) && best.as_ref().is_none_or(|(_, bv)| v > *bv) {
            best = Some((e, v));
        }
    }
    if best.is_some() {
        return best.map(|(e, _)| e);
    }
    for e in entries.iter().filter(|e| !e.yanked) {
        let Ok(v) = Version::parse(&e.vers) else {
            continue;
        };
        if fits(e, &v) && best.as_ref().is_none_or(|(_, bv)| v > *bv) {
            best = Some((e, v));
        }
    }
    best.map(|(e, _)| e)
}

/// The graph has no solution under the current choices (no version satisfies a request,
/// or conflicts did not settle) — as opposed to an index, network or configuration error.
#[derive(Debug)]
pub(crate) struct Unsatisfiable {
    message: String,
    /// The registry package version whose dependency could not be satisfied: resolving
    /// again without that version is how the resolver backtracks.
    blame: Vec<(Key, String)>,
}

impl Unsatisfiable {
    pub(crate) fn new(message: String) -> Self {
        Unsatisfiable {
            message,
            blame: Vec::new(),
        }
    }
}

impl std::fmt::Display for Unsatisfiable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Resolution attempts one `generate-lockfile` may spend across all backtracking branches.
const RESOLVE_ATTEMPTS: usize = 1024;

/// The search ran out of attempts before it settled: an error of its own, never
/// `Unsatisfiable`, since unexplored choices may still resolve.
#[derive(Debug)]
pub(crate) struct SearchBudgetExhausted;

impl std::fmt::Display for SearchBudgetExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "dependency resolution did not finish within {RESOLVE_ATTEMPTS} attempts; the graph \
             may still have a solution"
        )
    }
}

impl std::error::Error for SearchBudgetExhausted {}

fn search_budget_exhausted() -> anyhow::Error {
    anyhow::Error::new(SearchBudgetExhausted)
}

/// A backtracking branch's identity: its excluded versions, sorted.
fn branch_signature(excluded: &HashSet<(Key, String)>) -> Vec<String> {
    let mut signature: Vec<String> = excluded
        .iter()
        .map(|(k, v)| format!("{}\u{1f}{v}", key_string(k)))
        .collect();
    signature.sort();
    signature
}

/// The resolver key as one string, for the sets of packages the Rust limit is relaxed for.
fn key_string(k: &Key) -> String {
    format!("{}\u{1f}{}", k.0, k.1)
}

impl std::error::Error for Unsatisfiable {}

impl NativeResolver {
    pub(crate) fn resolve_graph(
        &self,
        roots: &[ManifestDirectDep],
        offline: bool,
    ) -> Result<Graph> {
        self.rust_affected.lock().unwrap().clear();
        self.set_relaxed(HashSet::new(), false);
        let result = self.resolve_graph_with_limit(roots, offline);
        // `fallback` is a preference. Only when the graph has no solution (not on a fetch or
        // configuration error) is the limit relaxed, and only for packages where it changes
        // the pick: one at a time, then all of them, then everywhere; a found graph is then
        // narrowed back to the fewest relaxed packages that still resolve.
        let limited = self.rust_limit.lock().unwrap().is_some();
        let unsatisfiable = result
            .as_ref()
            .err()
            .is_some_and(|e| e.downcast_ref::<Unsatisfiable>().is_some());
        if !limited || !unsatisfiable {
            return result;
        }
        let outcome = self.relax_until_resolved(roots, offline);
        self.set_relaxed(HashSet::new(), false);
        match outcome {
            Ok(Some(lock)) => Ok(lock),
            Ok(None) => result,
            Err(other) => Err(other),
        }
    }

    /// One attempt under the current relaxation: `Ok(None)` when the graph has no solution,
    /// any other error (fetch, configuration) passed on unchanged.
    fn try_relaxed(&self, roots: &[ManifestDirectDep], offline: bool) -> Result<Option<Graph>> {
        match self.resolve_graph_with_limit(roots, offline) {
            Ok(lock) => Ok(Some(lock)),
            Err(e) if e.downcast_ref::<Unsatisfiable>().is_some() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn relax_until_resolved(
        &self,
        roots: &[ManifestDirectDep],
        offline: bool,
    ) -> Result<Option<Graph>> {
        let affected: Vec<String> = self.rust_affected.lock().unwrap().clone();
        for one in &affected {
            self.set_relaxed(HashSet::from([one.clone()]), false);
            if let Some(lock) = self.try_relaxed(roots, offline)? {
                return Ok(Some(lock));
            }
        }
        let mut relaxed: HashSet<String> = affected.iter().cloned().collect();
        self.set_relaxed(relaxed.clone(), false);
        let mut found = self.try_relaxed(roots, offline)?;
        if found.is_none() {
            // Everywhere; the run still records every decision the limit would change.
            self.set_relaxed(HashSet::new(), true);
            if self.try_relaxed(roots, offline)?.is_none() {
                return Ok(None);
            }
            relaxed = self.rust_affected.lock().unwrap().iter().cloned().collect();
            self.set_relaxed(relaxed.clone(), false);
            found = self.try_relaxed(roots, offline)?;
        }
        let Some(mut lock) = found else {
            return Ok(None);
        };
        // Narrow: every decision that still resolves under the limit goes back under it.
        let mut candidates: Vec<String> = relaxed.iter().cloned().collect();
        candidates.sort();
        for decision in candidates {
            let mut fewer = relaxed.clone();
            fewer.remove(&decision);
            self.set_relaxed(fewer.clone(), false);
            // No solution, or a trial that could not be evaluated (budget, an index entry
            // unavailable offline): narrowing is optional, the lock already found stands.
            if let Ok(Some(smaller)) = self.try_relaxed(roots, offline) {
                relaxed = fewer;
                lock = smaller;
            }
        }
        Ok(Some(lock))
    }

    fn set_relaxed(&self, keys: HashSet<String>, all: bool) {
        *self.rust_relaxed.lock().unwrap() = keys;
        *self.rust_relax_all.lock().unwrap() = all;
    }

    /// Backtracking search over version choices. A branch is a set of registry versions ruled
    /// out; when it has no solution, each version that asked for the failing request opens
    /// its own child branch with that version ruled out as well (those with another version
    /// to fall back to first). Branches are explored depth first, each set once, so a wrong
    /// guess in one branch never removes a version from another: the search ends at the
    /// first graph that resolves, or with the original conflict once every branch failed.
    fn resolve_graph_with_limit(
        &self,
        roots: &[ManifestDirectDep],
        offline: bool,
    ) -> Result<Graph> {
        let mut index_cache: HashMap<Key, Vec<SparseIndexEntry>> = HashMap::new();
        let mut budget = RESOLVE_ATTEMPTS;
        let mut stack: Vec<HashSet<(Key, String)>> = vec![HashSet::new()];
        let mut seen: HashSet<Vec<String>> = HashSet::new();
        let mut first_error: Option<anyhow::Error> = None;
        while let Some(excluded) = stack.pop() {
            if !seen.insert(branch_signature(&excluded)) {
                continue;
            }
            let error =
                match self.resolve_branch(roots, offline, &mut index_cache, &excluded, &mut budget)
                {
                    Ok(lock) => return Ok(lock),
                    Err(error) => error,
                };
            let Some(unsatisfiable) = error.downcast_ref::<Unsatisfiable>() else {
                return Err(error);
            };
            let mut open: Vec<(Key, String)> = Vec::new();
            for b in &unsatisfiable.blame {
                if !excluded.contains(b) && !open.contains(b) {
                    open.push(b.clone());
                }
            }
            let has_alternative = |(k, v): &(Key, String)| {
                index_cache.get(k).is_some_and(|entries| {
                    entries.iter().any(|e| {
                        !e.yanked
                            && e.vers != *v
                            && !excluded.contains(&(k.clone(), e.vers.clone()))
                    })
                })
            };
            // Stable: blame order within each group; pushed in reverse so the preferred
            // child is explored first.
            open.sort_by_key(|b| !has_alternative(b));
            for b in open.into_iter().rev() {
                let mut child = excluded.clone();
                child.insert(b);
                stack.push(child);
            }
            first_error.get_or_insert(error);
            // Only branches not explored yet count as left over.
            stack.retain(|s| !seen.contains(&branch_signature(s)));
            if budget == 0 && !stack.is_empty() {
                // Branches left unexplored: not a proof that the graph has no solution, so
                // not `Unsatisfiable` (which would relax the Rust limit).
                return Err(search_budget_exhausted());
            }
        }
        Err(first_error.unwrap_or_else(search_budget_exhausted))
    }

    /// One branch of the search: resolution restarted with the requirements and features
    /// learnt from conflicts (per crate and compatibility range) until it settles.
    fn resolve_branch(
        &self,
        roots: &[ManifestDirectDep],
        offline: bool,
        index_cache: &mut HashMap<Key, Vec<SparseIndexEntry>>,
        excluded: &HashSet<(Key, String)>,
        budget: &mut usize,
    ) -> Result<Graph> {
        let mut pins: HashMap<PinKey, Pin> = HashMap::new();
        loop {
            if *budget == 0 {
                return Err(search_budget_exhausted());
            }
            *budget -= 1;
            let restart = match self.resolve_once(roots, offline, &pins, index_cache, excluded)? {
                Ok(lock) => return Ok(lock),
                Err(restart) => restart,
            };
            let pin = pins.entry(restart.key).or_default();
            let mut learnt = false;
            if !pin.reqs.contains(&restart.req) {
                pin.reqs.push(restart.req);
                learnt = true;
            }
            for f in restart.features {
                if !pin.features.contains(&f) {
                    pin.features.push(f);
                    learnt = true;
                }
            }
            if !learnt {
                return Err(anyhow::Error::new(Unsatisfiable::new(
                    "dependency resolution did not converge: a conflict repeats".to_string(),
                )));
            }
        }
    }

    /// `Err(restart)` asks for a restart with more pinned on one crate.
    fn resolve_once(
        &self,
        roots: &[ManifestDirectDep],
        offline: bool,
        pins: &HashMap<PinKey, Pin>,
        index_cache: &mut HashMap<Key, Vec<SparseIndexEntry>>,
        excluded: &HashSet<(Key, String)>,
    ) -> Result<std::result::Result<Graph, Restart>> {
        let patches = self.patches.lock().unwrap().clone();
        let config = self.config.lock().unwrap().clone();
        let preferred = self.preferred.lock().unwrap().clone();
        let rust_limit = *self.rust_limit.lock().unwrap();
        let relaxed = self.rust_relaxed.lock().unwrap().clone();
        let relax_all = *self.rust_relax_all.lock().unwrap();
        // For each registry package requested by another registry package: that parent and
        // its version, to blame when the request has no solution.
        let mut parent_of: HashMap<Key, Vec<(Key, String)>> = HashMap::new();
        let mut packages = self.local_packages.lock().unwrap();
        let packages = packages.get_or_insert_with(|| {
            let pins = self.git_pins.lock().unwrap().clone();
            LocalPackages::new(self.cache_dir.as_deref(), config, pins)
        });
        let mut nodes: Vec<Node> = Vec::new();
        let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
        let mut answers: HashMap<Asked, usize> = HashMap::new();
        let mut requested_by: HashMap<Key, String> = HashMap::new();
        let mut seen: HashSet<(Key, String, Vec<String>, bool)> = HashSet::new();
        let mut queue: VecDeque<ManifestDirectDep> = roots.iter().cloned().collect();
        let key = |r: &ManifestDirectDep| -> Key { (r.source.clone(), r.name.clone()) };

        while !queue.is_empty() {
            let wave: Vec<ManifestDirectDep> = queue
                .drain(..)
                .filter(|r| {
                    let mut f = r.features.clone();
                    f.sort();
                    f.dedup();
                    seen.insert((key(r), r.req.clone(), f, r.default_features))
                })
                .collect();
            let to_fetch: Vec<Key> = wave
                .iter()
                .map(key)
                .filter(|k| {
                    let is_there = index_cache.contains_key(k) || is_local(&k.0);
                    !is_there && patches.get(&k.0, &k.1).is_none()
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            self.fetch_entries(&to_fetch, offline, index_cache)?;

            for r in wave {
                let asked = key(&r);
                let mut k = asked.clone();
                // Why a patch does not answer this request.
                let mut refused = None;
                if let Some((dir, dep)) = patches.get(&r.source, &r.name) {
                    let name = dep.package_name.as_ref().unwrap_or(&r.name);
                    let patch = (packages.source_of(dep, dir)?, name.clone());
                    let package = packages.get(&patch, offline);
                    let package = package.with_context(|| format!("patch for `{}`", r.name))?;
                    let version = &package.entry.vers;
                    if accepts(&r.req, version) {
                        k = patch;
                    } else {
                        refused = Some(format!(
                            "patch for `{}` has version {version}, which does not satisfy the requirement `{}`",
                            r.name, r.req
                        ));
                    }
                }
                let refuse = |message: &str, other: Option<anyhow::Error>| {
                    let message = match other {
                        Some(other) => format!("{message}, and there is no other: {other:#}"),
                        None => message.to_string(),
                    };
                    anyhow::Error::new(Unsatisfiable {
                        message,
                        blame: parent_of.get(&asked).cloned().unwrap_or_default(),
                    })
                };
                if is_local(&k.0) {
                    let package = packages.get(&k, offline)?;
                    let entry = &package.entry;
                    if !accepts(&r.req, &entry.vers) {
                        let (name, version, req) = (&entry.name, &entry.vers, &r.req);
                        let (at, by) = (&k.0, requested_by.get(&asked));
                        let by = by.map(|by| format!(" (required by {by})"));
                        let by = by.unwrap_or_default();
                        let message = format!(
                            "{name}{by} is {version} in {at}, which does not satisfy `{req}`"
                        );
                        return Err(refuse(&message, None));
                    }
                    if !by_key.contains_key(&k) {
                        by_key.insert(k.clone(), vec![nodes.len()]);
                        nodes.push(Node::local(&package));
                    }
                } else if !index_cache.contains_key(&k) {
                    // Asked for only because the patch was refused.
                    let fetched =
                        self.fetch_entries(std::slice::from_ref(&k), offline, index_cache);
                    fetched.map_err(|other| match &refused {
                        Some(message) => refuse(message, Some(other)),
                        None => other,
                    })?;
                }
                let known = by_key.get(&k).map(Vec::as_slice).unwrap_or_default();
                let fits = |i: &usize| accepts(&r.req, &nodes[*i].version);
                // One version for each compatibility range, and the highest one for each
                // requirement: `>=0.59` next to `0.60` gets 0.61 of its own, as with Cargo.
                let range = match known {
                    [] => None,
                    _ if is_local(&k.0) => None,
                    _ => {
                        let locked = preferred.get(&k).map(Vec::as_slice).unwrap_or_default();
                        let entries: Vec<SparseIndexEntry> =
                            allowed(&index_cache[&k], &k, excluded);
                        let req = std::slice::from_ref(&r.req);
                        let limit = rust_limit;
                        let pick = pick_version(&entries, req, &r.features, locked, limit);
                        pick.map(|pick| compat_range(&pick.vers))
                    }
                };
                let in_range = |i: &usize| {
                    let own = compat_range(&nodes[*i].version);
                    range.as_ref().is_none_or(|range| *range == own)
                };
                let conflicts =
                    |i: &usize| same_compat_range(&nodes[*i].version, &lowest_bound(&r.req));
                let existing = known
                    .iter()
                    .find(|i| fits(i) && in_range(i))
                    .map(|i| Ok(*i));
                let existing = existing.or_else(|| {
                    let other = known.iter().find(|i| !fits(i) && conflicts(i));
                    other.map(|i| Err(*i))
                });
                let idx = match existing {
                    // The version fits but lacks a feature this edge asks for: restart with
                    // the feature pinned, so the range picks a version that has it.
                    Some(Ok(i)) if !node_offers(&nodes[i], &r.features) => {
                        return Ok(Err(Restart {
                            key: (k, compat_range(&nodes[i].version)),
                            req: r.req.clone(),
                            features: r.features.clone(),
                        }));
                    }
                    Some(Ok(i)) => i,
                    Some(Err(conflicting)) => {
                        // Same compatibility range, no shared version yet: restart with both
                        // requirements pinned, as a unifying resolver would.
                        return Ok(Err(Restart {
                            key: (k, compat_range(&nodes[conflicting].version)),
                            req: r.req.clone(),
                            features: r.features.clone(),
                        }));
                    }
                    None => {
                        let node = {
                            // Without the versions ruled out by backtracking.
                            let entries = &allowed(&index_cache[&k], &k, excluded);
                            let locked = preferred.get(&k).cloned().unwrap_or_default();
                            let mut reqs = vec![r.req.clone()];
                            let mut wanted = r.features.clone();
                            // A pin belongs to the range of the version it was learnt on, which a
                            // wide requirement (`*`, `>=0.8, <2`) does not name: pick, apply the
                            // pin of the range the pick landed in, pick again, until a pick lands
                            // in a range whose pin is already applied (or has none).
                            let mut applied: HashSet<String> = HashSet::new();
                            // A decision is this package for this requirement: relaxing one
                            // version range leaves the package's other ranges under the limit.
                            let k_str = format!("{}|{}", key_string(&k), r.req);
                            let limit =
                                rust_limit.filter(|_| !relax_all && !relaxed.contains(&k_str));
                            let chosen = loop {
                                let Some(pick) =
                                    pick_version(entries, &reqs, &wanted, &locked, limit)
                                else {
                                    break None;
                                };
                                let range = compat_range(&pick.vers);
                                if !applied.insert(range.clone()) {
                                    break Some(pick);
                                }
                                let Some(pin) = pins.get(&(k.clone(), range)) else {
                                    break Some(pick);
                                };
                                reqs.extend(pin.reqs.iter().cloned());
                                wanted.extend(pin.features.iter().cloned());
                            };
                            let chosen = chosen.ok_or_else(|| {
                                let by = requested_by
                                    .get(&k)
                                    .map(|p| format!(" (required by {p})"))
                                    .unwrap_or_default();
                                let what = if index_cache[&k].is_empty() {
                                    "the crate is not in the index".to_string()
                                } else {
                                    format!(
                                        "no non-yanked version satisfies {}",
                                        reqs.join(" and ")
                                    )
                                };
                                let message = format!(
                                    "resolving {} {}{by} from {}: {what}",
                                    r.name, r.req, r.source
                                );
                                match &refused {
                                    Some(refused) => {
                                        refuse(refused, Some(anyhow::anyhow!(message)))
                                    }
                                    None => refuse(&message, None),
                                }
                            })?;
                            // Where the Rust limit changes the pick: a candidate for relaxing
                            // it if the graph turns out to have no solution.
                            if rust_limit.is_some() {
                                let limited =
                                    pick_version(entries, &reqs, &wanted, &locked, rust_limit);
                                let free = pick_version(entries, &reqs, &wanted, &locked, None);
                                if limited.map(|e| &e.vers) != free.map(|e| &e.vers) {
                                    let mut affected = self.rust_affected.lock().unwrap();
                                    if !affected.contains(&k_str) {
                                        affected.push(k_str.clone());
                                    }
                                }
                            }
                            Node::from_entry(chosen, &r.source)
                        };
                        nodes.push(node);
                        let i = nodes.len() - 1;
                        by_key.entry(k.clone()).or_default().push(i);
                        i
                    }
                };

                answers.insert((asked, r.req.clone()), idx);

                let mut feats = r.features.clone();
                if r.default_features && nodes[idx].features.contains_key("default") {
                    feats.push("default".to_string());
                }
                let mut dep_feats = nodes[idx].enable(&feats);
                let parent = format!("{} {}", nodes[idx].name, nodes[idx].version);
                let parent_source = nodes[idx]
                    .source
                    .clone()
                    .unwrap_or_else(|| r.source.clone());
                for d in nodes[idx].deps.clone() {
                    if d.optional && !nodes[idx].activated.contains(&d.name) {
                        continue;
                    }
                    let more = dep_feats.remove(&d.name).unwrap_or_default();
                    let first = nodes[idx].requested.insert(d.name.clone());
                    if !first && more.is_empty() {
                        continue;
                    }
                    let pkg_name = d.package.clone().unwrap_or_else(|| d.name.clone());
                    let source = d.registry.as_deref().map(named_source);
                    let source = source.unwrap_or_else(|| parent_source.clone());
                    let target = (source.clone(), pkg_name.clone());
                    nodes[idx]
                        .dependencies
                        .insert((target.clone(), d.req.clone()));
                    requested_by.entry(target).or_insert_with(|| parent.clone());
                    // A registry parent can be backtracked (another version tried); a path or
                    // workspace one cannot.
                    let parent_is_registry = nodes[idx]
                        .source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"));
                    if parent_is_registry {
                        parent_of
                            .entry((source.clone(), pkg_name.clone()))
                            .or_default()
                            .push((
                                (parent_source.clone(), nodes[idx].name.clone()),
                                nodes[idx].version.clone(),
                            ));
                    }
                    let mut features = d.features.clone();
                    features.extend(more);
                    queue.push_back(ManifestDirectDep {
                        name: pkg_name,
                        req: d.req.clone(),
                        source,
                        features,
                        default_features: d.default_features,
                    });
                }
            }
        }

        let entry = |idx: &usize| {
            let node = &nodes[*idx];
            entries::full(&node.name, &node.version, node.source.as_deref())
        };
        let answers = answers
            .iter()
            .map(|(asked, idx)| (asked.clone(), entry(idx)));
        let answers: HashMap<Asked, String> = answers.collect();
        let locked = nodes.iter().map(|node| CargoLockPackage {
            name: node.name.clone(),
            version: node.version.clone(),
            source: node.source.clone(),
            checksum: (!node.checksum.is_empty()).then(|| node.checksum.clone()),
            dependencies: node
                .dependencies
                .iter()
                .filter_map(|asked| answers.get(asked).cloned())
                .collect(),
        });
        let mut lock = CargoLock {
            version: 3,
            packages: locked.collect(),
            unused_patches: Vec::new(),
        };
        lock.packages.sort_by(entries::compare);
        // Cargo notes the patches that no requirement took.
        for (name, (dir, dep)) in patches.all() {
            let name = dep.package_name.as_deref().unwrap_or(name);
            let key = (packages.source_of(dep, dir)?, name.to_string());
            if by_key.contains_key(&key) {
                continue;
            }
            let package = packages.get(&key, offline);
            let package = package.with_context(|| format!("patch for `{name}`"))?;
            lock.unused_patches.push(CargoLockPackage {
                name: package.entry.name.clone(),
                version: package.entry.vers.clone(),
                source: package.source.clone(),
                checksum: None,
                dependencies: Vec::new(),
            });
        }
        lock.unused_patches.sort_by(entries::compare);
        Ok(Ok(Graph { lock, answers }))
    }

    /// Fetches the index entries of `keys`, in parallel when there are several.
    fn fetch_entries(
        &self,
        keys: &[Key],
        offline: bool,
        index_cache: &mut HashMap<Key, Vec<SparseIndexEntry>>,
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        // A crate the index does not have (404) has no versions: the request fails at pick
        // time, where the resolver can blame the version that asked for it and backtrack.
        let none_if_missing = |res: Result<Vec<SparseIndexEntry>>| match res {
            Err(e) if e.downcast_ref::<Unsatisfiable>().is_some() => Ok(Vec::new()),
            other => other,
        };
        if keys.len() == 1 {
            let k = &keys[0];
            let entries = none_if_missing(self.source_for(&k.0)?.versions(&k.1, offline))?;
            index_cache.insert(k.clone(), entries);
            return Ok(());
        }
        let n = keys.len();
        let cursor = std::sync::atomic::AtomicUsize::new(0);
        let results: Vec<std::sync::Mutex<Option<Result<Vec<SparseIndexEntry>>>>> =
            (0..n).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..n.min(32) {
                s.spawn(|| loop {
                    let i = cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let res = self
                        .source_for(&keys[i].0)
                        .and_then(|src| src.versions(&keys[i].1, offline));
                    *results[i].lock().unwrap() = Some(res);
                });
            }
        });
        for (k, slot) in keys.iter().zip(results) {
            index_cache.insert(
                k.clone(),
                none_if_missing(slot.into_inner().unwrap().unwrap())?,
            );
        }
        Ok(())
    }
}

/// The lowest version a requirement can accept, to tell which compatibility range it is in.
fn lowest_bound(req: &str) -> String {
    let clean = req.trim().trim_matches('"');
    let first = clean.split(',').next().unwrap_or("").trim();
    let digits = first.trim_start_matches(['^', '~', '=', '>', '<', ' ']);
    let mut parts: Vec<&str> = digits.split('.').collect();
    while parts.len() < 3 {
        parts.push("0");
    }
    parts[..3]
        .iter()
        .map(|p| if p.is_empty() || *p == "*" { "0" } else { p })
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_ranges_follow_cargo() {
        assert!(same_compat_range("1.2.0", "1.9.9"));
        assert!(!same_compat_range("1.2.0", "2.0.0"));
        assert!(same_compat_range("0.7.1", "0.7.3"));
        assert!(!same_compat_range("0.7.1", "0.8.0"));
        assert_eq!(lowest_bound("^1.5"), "1.5.0");
        assert_eq!(lowest_bound(">=0.7, <0.9"), "0.7.0");
        assert_eq!(lowest_bound("*"), "0.0.0");
    }
}

#[cfg(test)]
#[path = "resolve_graph_pick_tests.rs"]
mod pick_tests;

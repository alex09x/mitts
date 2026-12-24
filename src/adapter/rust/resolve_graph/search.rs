/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The search for a graph that answers every dependency.
//!
//! Many graphs do, and which one is found depends on the order of the search. It is that of
//! Cargo, so the versions are too: the dependency with the fewest candidates is answered first,
//! of several that of the package that came first, and each takes the first candidate that goes
//! with what is there. When there is none, the search goes back to the last choice made before
//! the conflict was there, and takes the next candidate.

use anyhow::{anyhow, Result};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::packages::{Brought, Id, Packages, Want, ROOT};
use super::state::{Mark, State};

/// Decisions that one search may make. Graphs of 2,000 packages take some 10,000.
const DECISIONS: usize = 5_000_000;

/// A dependency, and which of its candidates are left.
#[derive(Clone)]
struct Choice {
    parent: Id,
    want: Want,
    next: usize,
    /// The one after the last that was given, if it is known.
    peeked: Option<Id>,
    /// Why the others were left out: packages in the graph.
    conflicts: BTreeSet<Id>,
    /// A feature that a candidate does not have.
    missing: Option<String>,
}

impl Choice {
    /// The next candidate that goes with the graph, and whether there are more.
    fn next(&mut self, state: &State, packages: &Packages<'_>) -> Option<(Id, bool)> {
        while let Some(id) = self.want.candidates.get(self.next).copied() {
            self.next += 1;
            if let Some(other) = state.against(id, packages) {
                self.conflicts.insert(other);
            } else if let Some(first) = self.peeked.replace(id) {
                return Some((first, true));
            }
        }
        self.peeked.take().map(|last| (last, false))
    }
}

/// Where the search can go on with another candidate.
struct Point {
    mark: Mark,
    choice: Choice,
}

/// Dependencies that have no answer while certain packages are in the graph.
#[derive(Default)]
struct Hopeless {
    /// By the number of the dependency.
    while_there: HashMap<usize, Vec<BTreeSet<Id>>>,
    with: HashMap<Id, HashSet<usize>>,
}

impl Hopeless {
    fn learn(&mut self, dep: usize, packages: &BTreeSet<Id>) {
        let known = self.while_there.entry(dep).or_default();
        if known.iter().any(|known| known.is_subset(packages)) {
            return;
        }
        known.push(packages.clone());
        for id in packages {
            self.with.entry(*id).or_default().insert(dep);
        }
    }

    fn find(
        &self,
        dep: usize,
        with: Option<Id>,
        state: &State,
        packages: &Packages<'_>,
    ) -> Option<&BTreeSet<Id>> {
        let mut known = self.while_there.get(&dep)?.iter();
        known.find(|set| {
            with.is_none_or(|id| set.contains(&id)) && state.all_since(*set, packages).is_some()
        })
    }
}

enum Taken {
    /// With these dependencies.
    New(Rc<Brought>),
    /// It is there with these features.
    Known,
    /// Not together with this package.
    Against(Id),
}

pub(super) struct Search<'p, 'r> {
    packages: &'p mut Packages<'r>,
    state: State,
    points: Vec<Point>,
    hopeless: Hopeless,
}

impl<'p, 'r> Search<'p, 'r> {
    pub(super) fn new(packages: &'p mut Packages<'r>) -> Self {
        Self {
            packages,
            state: State::default(),
            points: Vec::new(),
            hopeless: Hopeless::default(),
        }
    }

    pub(super) fn run(mut self) -> Result<State> {
        let slot = self.packages.get(ROOT).slot;
        self.state.take(slot, ROOT);
        let brought = self.packages.brought((ROOT, Rc::default(), false))?;
        let brought = brought.map_err(|feature| anyhow!("no feature {feature}"))?;
        self.state.push(ROOT, brought);
        let mut first_failure = None;
        let mut decisions = 0;
        while let Some((parent, want)) = self.state.pop() {
            let mut choice = Choice {
                parent,
                want,
                next: 0,
                peeked: None,
                conflicts: BTreeSet::new(),
                missing: None,
            };
            let mut is_resumed = false;
            loop {
                let next = choice.next(&self.state, self.packages);
                let (id, has_more) = match next {
                    Some(next) => next,
                    None => {
                        if first_failure.is_none() {
                            first_failure = Some(self.why(&choice));
                        }
                        // What a resumed choice has met after its return is not all of the cause.
                        if !is_resumed {
                            let dep = choice.want.dep.number;
                            self.hopeless.learn(dep, &choice.conflicts);
                        }
                        let Some(point) = self.point_before(&choice, is_resumed) else {
                            return Err(anyhow!(first_failure.unwrap_or_default()));
                        };
                        self.state.go_back(point.mark);
                        choice = point.choice;
                        is_resumed = true;
                        let next = choice.next(&self.state, self.packages);
                        next.expect("a point has another candidate")
                    }
                };
                decisions += 1;
                if decisions > DECISIONS {
                    return Err(anyhow!(
                        "dependency resolution did not finish within {DECISIONS} decisions; the \
                         graph may still have a solution"
                    ));
                }
                let mark = self.state.mark();
                let point = has_more.then(|| Point {
                    mark,
                    choice: choice.clone(),
                });
                match self.take(&mut choice, id)? {
                    Taken::Known => {}
                    Taken::Against(other) => {
                        choice.conflicts.insert(other);
                        self.state.go_back(mark);
                        continue;
                    }
                    Taken::New(brought) => {
                        if let Some(conflicts) = self.why_hopeless(id, &brought) {
                            choice.conflicts.extend(conflicts);
                            self.state.go_back(mark);
                            continue;
                        }
                        self.state.push(id, brought);
                    }
                }
                self.points.extend(point);
                break;
            }
        }
        Ok(self.state)
    }

    fn take(&mut self, choice: &mut Choice, id: Id) -> Result<Taken> {
        let (want, dep) = (&choice.want, &choice.want.dep);
        self.state.decide();
        self.state.edges.push((choice.parent, dep.clone(), id));
        let listed = self.packages.get(id);
        if self.state.at(listed.slot).is_some() {
            let has_default = dep.default_features && self.packages.has_default(id);
            if self.state.has_features(id, &want.features, has_default) {
                return Ok(Taken::Known);
            }
        } else {
            let listed = self.packages.get(id);
            self.state.take(listed.slot, id);
            if let Some(library) = &listed.entry.links {
                self.state.link(library, id);
            }
            let (source, _) = &dep.asked.0;
            if listed.key.0 != *source {
                // A patch: it is the version of the source that it patches as well, for the
                // compatibility range that it is in.
                let version = listed.version.clone();
                let patched = (source.clone(), listed.key.1.clone());
                let slot = self.packages.slot(&patched, &version);
                if let Some(other) = self.state.at(slot) {
                    return Ok(Taken::Against(other));
                }
                self.state.take(slot, id);
            }
        }
        let with = (id, want.features.clone(), dep.default_features);
        match self.packages.brought(with)? {
            Ok(brought) => {
                self.state.turn_on(id, &brought.features);
                Ok(Taken::New(brought))
            }
            Err(feature) => {
                choice.missing = Some(feature);
                Ok(Taken::Against(choice.parent))
            }
        }
    }

    /// The packages because of which a dependency will have no answer, now that `id` is there.
    fn why_hopeless(&self, id: Id, brought: &Brought) -> Option<BTreeSet<Id>> {
        let without =
            |set: &BTreeSet<Id>| set.iter().copied().filter(|other| *other != id).collect();
        let (state, packages) = (&self.state, &*self.packages);
        let mut own = brought.wants.iter().map(|want| want.dep.number);
        let own = own.find_map(|dep| self.hopeless.find(dep, None, state, packages));
        if let Some(set) = own {
            return Some(without(set));
        }
        let known = self.hopeless.with.get(&id)?;
        let mut waiting = state.waiting();
        waiting.find_map(|(parent, want)| {
            let dep = known.get(&want.dep.number)?;
            let set = self.hopeless.find(*dep, Some(id), state, packages)?;
            let mut because: BTreeSet<Id> = without(set);
            because.insert(parent);
            Some(because)
        })
    }

    /// The last point from before the conflicts of `choice` were there.
    fn point_before(&mut self, choice: &Choice, is_resumed: bool) -> Option<Point> {
        let involved = std::iter::once(&choice.parent).chain(&choice.conflicts);
        let since = self.state.all_since(involved, self.packages);
        let since = since.filter(|_| !is_resumed);
        while let Some(point) = self.points.pop() {
            if since.is_none_or(|since| point.mark.age < since) {
                return Some(point);
            }
        }
        None
    }

    fn why(&mut self, choice: &Choice) -> String {
        let of = |id: Id, packages: &Packages<'_>| {
            let entry = &packages.get(id).entry;
            match id {
                ROOT => entry.name.clone(),
                _ => format!("{} {}", entry.name, entry.vers),
            }
        };
        let asked = &choice.want.dep.asked;
        let ((source, name), req) = asked;
        let by = match choice.parent {
            ROOT => String::new(),
            parent => format!(" (required by {})", of(parent, self.packages)),
        };
        let mut why = Vec::new();
        if choice.want.candidates.is_empty() {
            why.push(self.packages.why_none(asked));
        }
        if let Some(feature) = &choice.missing {
            why.push(format!("it does not have the feature `{feature}`"));
        }
        for id in choice.conflicts.iter().filter(|id| **id != choice.parent) {
            let mut edges = self.state.edges.iter();
            let edge = edges.find(|(_, _, child)| child == id);
            let needs = edge.map(|(parent, dep, _)| {
                let req = &dep.asked.1;
                format!(" ({} needs {req})", of(*parent, self.packages))
            });
            let (other, needs) = (of(*id, self.packages), needs.unwrap_or_default());
            let library = self.packages.get(*id).entry.links.as_ref();
            let mut candidates = choice.want.candidates.iter();
            let is_shared = candidates.any(|candidate| {
                let candidate = self.packages.get(*candidate);
                let is_other = candidate.slot != self.packages.get(*id).slot;
                is_other && library.is_some() && candidate.entry.links.as_ref() == library
            });
            why.push(match library.filter(|_| is_shared) {
                Some(library) => {
                    format!("it and {other}{needs} both link the native library `{library}`")
                }
                None => format!("it does not go with {other}{needs}"),
            });
        }
        let why = why.join("; ");
        format!("resolving {name} {req}{by} from {source}: {why}")
    }
}

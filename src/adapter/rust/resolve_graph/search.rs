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
//!
//! Cargo takes the age of a package for that of all its dependencies. Those of a feature may have
//! come later, so it can go back too far and miss a graph. When its way finds nothing, a second
//! search goes back only as far as is sure.

use anyhow::{anyhow, bail, Result};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::packages::{Brought, Id, Packages, Want, ROOT};
use super::state::{Mark, State};
use super::Key;

/// Decisions that the search may make. Graphs of 2,000 packages take some 10,000.
const DECISIONS: usize = 5_000_000;
/// The same for the second search. Cargo does without it, so it is not to take long.
const MORE_DECISIONS: usize = 500_000;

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
    /// The decision that has brought the dependency, or a later one that is part of the cause and
    /// is not the choice of a package: it has turned on a feature.
    since: usize,
    /// Whether nothing but `conflicts` is in the way: then it is so in other graphs as well.
    is_general: bool,
    /// A feature that a candidate does not have.
    missing: Option<String>,
}

/// Why a candidate will not do.
struct Cause {
    packages: BTreeSet<Id>,
    /// See [`Choice::since`].
    since: Option<usize>,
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
    /// By [`Want::number`].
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
    /// It does not have this feature.
    Without(String),
}

enum End {
    Found(Box<State>),
    /// There is no graph, and this is the first thing that had no answer.
    Nothing(String),
    Unfinished,
}

/// `links`: the native libraries that members link, and the member.
pub(super) fn find(packages: &mut Packages<'_>, links: &[(String, Key)]) -> Result<State> {
    find_within(packages, links, DECISIONS, MORE_DECISIONS)
}

pub(super) fn find_within(
    packages: &mut Packages<'_>,
    links: &[(String, Key)],
    limit: usize,
    second_limit: usize,
) -> Result<State> {
    let why = match Search::new(packages, false).run(links, limit)? {
        End::Found(graph) => return Ok(*graph),
        End::Nothing(why) => why,
        End::Unfinished => bail!(
            "dependency resolution did not finish within {limit} decisions; the graph may still \
             have a solution"
        ),
    };
    let more = match Search::new(packages, true).run(links, second_limit)? {
        End::Found(graph) => return Ok(*graph),
        End::Nothing(_) => None,
        End::Unfinished => Some(format!(
            "a second search did not finish within {second_limit} decisions; the graph may still \
             have a solution"
        )),
    };
    let unread = packages.unread.iter().cloned();
    let all: Vec<String> = std::iter::once(why).chain(unread).chain(more).collect();
    bail!(all.join("; "))
}

struct Search<'p, 'r> {
    packages: &'p mut Packages<'r>,
    state: State,
    points: Vec<Point>,
    hopeless: Hopeless,
    /// Whether this is the second search.
    is_careful: bool,
}

impl<'p, 'r> Search<'p, 'r> {
    fn new(packages: &'p mut Packages<'r>, is_careful: bool) -> Self {
        Self {
            packages,
            state: State::default(),
            points: Vec::new(),
            hopeless: Hopeless::default(),
            is_careful,
        }
    }

    fn run(mut self, links: &[(String, Key)], limit: usize) -> Result<End> {
        let slot = self.packages.get(ROOT).slot;
        self.state.take(slot, ROOT);
        for (library, member) in links {
            self.state.link_member(library, member);
        }
        let brought = self.packages.brought((ROOT, Rc::default(), false))?;
        let brought = brought.map_err(|feature| anyhow!("no feature {feature}"))?;
        self.state.push(ROOT, brought);
        let mut first_failure = None;
        let mut decisions = 0;
        while let Some(waiting) = self.state.pop() {
            let mut choice = Choice {
                parent: waiting.parent,
                want: waiting.want.clone(),
                next: 0,
                peeked: None,
                conflicts: BTreeSet::new(),
                since: waiting.since,
                is_general: true,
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
                        if !is_resumed && choice.is_general {
                            let number = choice.want.number;
                            self.hopeless.learn(number, &choice.conflicts);
                        }
                        let Some(point) = self.point_before(&choice, is_resumed) else {
                            return Ok(End::Nothing(first_failure.unwrap_or_default()));
                        };
                        self.state.go_back(point.mark);
                        choice = point.choice;
                        is_resumed = true;
                        let next = choice.next(&self.state, self.packages);
                        next.expect("a point has another candidate")
                    }
                };
                decisions += 1;
                if decisions > limit {
                    return Ok(End::Unfinished);
                }
                let mark = self.state.mark();
                let point = has_more.then(|| Point {
                    mark,
                    choice: choice.clone(),
                });
                match self.take(&choice, id)? {
                    Taken::Known => {}
                    Taken::Against(other) => {
                        choice.conflicts.insert(other);
                        self.state.go_back(mark);
                        continue;
                    }
                    Taken::Without(feature) => {
                        choice.missing = Some(feature);
                        self.state.go_back(mark);
                        continue;
                    }
                    Taken::New(brought) => {
                        if let Some(cause) = self.why_hopeless(id, &brought) {
                            choice.conflicts.extend(cause.packages);
                            choice.is_general &= cause.since.is_none();
                            choice.since = choice.since.max(cause.since.unwrap_or(0));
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
        Ok(End::Found(Box::new(self.state)))
    }

    fn take(&mut self, choice: &Choice, id: Id) -> Result<Taken> {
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
        Ok(match self.packages.brought(with)? {
            Ok(brought) => {
                self.state.turn_on(id, &brought.features);
                Taken::New(brought)
            }
            Err(feature) => Taken::Without(feature),
        })
    }

    /// Why a dependency will have no answer, now that `id` is there.
    fn why_hopeless(&self, id: Id, brought: &Brought) -> Option<Cause> {
        let others =
            |set: &BTreeSet<Id>| set.iter().copied().filter(|other| *other != id).collect();
        let (state, packages) = (&self.state, &*self.packages);
        let mut own = brought.wants.iter();
        let own = own.find_map(|want| self.hopeless.find(want.number, None, state, packages));
        if let Some(set) = own {
            return Some(Cause {
                packages: others(set),
                since: None,
            });
        }
        let known = self.hopeless.with.get(&id)?;
        let mut waiting = state.waiting();
        waiting.find_map(|waiting| {
            let number = known.get(&waiting.want.number)?;
            let set = self.hopeless.find(*number, Some(id), state, packages)?;
            let mut packages: BTreeSet<Id> = others(set);
            let since = self.is_careful.then_some(waiting.since);
            if since.is_none() {
                packages.insert(waiting.parent);
            }
            Some(Cause { packages, since })
        })
    }

    /// The last point from before the dependency of `choice` and all that is in its way were
    /// there. Without going back that far it has no answer.
    fn point_before(&mut self, choice: &Choice, is_resumed: bool) -> Option<Point> {
        let own = match self.is_careful {
            true => Some(choice.since),
            false => self.state.all_since([&choice.parent], self.packages),
        };
        let since = self.state.all_since(&choice.conflicts, self.packages);
        let since = since.zip(own).map(|(since, own)| since.max(own));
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
        for id in &choice.conflicts {
            let mut edges = self.state.edges.iter();
            let edge = edges.find(|(_, _, child)| child == id);
            let needs = edge.map(|(parent, dep, _)| {
                let req = &dep.asked.1;
                format!(" ({} needs {req})", of(*parent, self.packages))
            });
            let (other, needs) = (of(*id, self.packages), needs.unwrap_or_default());
            let candidates = choice.want.candidates.iter();
            let candidates = candidates.map(|candidate| self.packages.get(*candidate));
            let others = candidates.filter(|c| c.slot != self.packages.get(*id).slot);
            let mut linked = others.filter_map(|candidate| candidate.entry.links.as_deref());
            let shared = linked.find(|library| self.state.linked_by(library) == Some(*id));
            why.push(match shared {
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

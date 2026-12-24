/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The graph as far as the search has got: the versions taken, their features, and the
//! dependencies still to answer. All changes are written down, so that the search can go back to
//! an earlier [`Mark`].

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::package::Dep;
use super::packages::{Brought, Id, Packages, Want, ROOT};
use super::Key;

/// The dependencies that one package has brought.
struct Frame {
    parent: Id,
    brought: Rc<Brought>,
    next: usize,
    /// The decision that has brought them. The package itself may be older: more of its features
    /// were asked for later.
    age: usize,
}

/// A dependency to answer.
pub(super) struct Waiting<'a> {
    pub(super) parent: Id,
    pub(super) want: &'a Want,
    /// Since when it is there.
    pub(super) since: usize,
}

impl Frame {
    /// How many candidates the next dependency has.
    fn count(&self) -> Option<usize> {
        let next = self.brought.wants.get(self.next);
        next.map(|want| want.candidates.len())
    }
}

enum Change {
    Taken(usize),
    Linked(String),
    Feature(Id, String),
    Pushed,
    Popped(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Mark {
    /// How many decisions had been made.
    pub(super) age: usize,
    changes: usize,
    edges: usize,
}

#[derive(Default)]
pub(super) struct State {
    age: usize,
    /// The version in each slot, and its age.
    taken: Vec<Option<(Id, usize)>>,
    /// The package that links each native library (`links`).
    links: HashMap<String, Id>,
    /// The members among them. One can be asked for as well, through a patch.
    members: HashMap<String, Key>,
    features: HashMap<Id, BTreeSet<String>>,
    /// Which version a dependency of a package got.
    pub(super) edges: Vec<(Id, Rc<Dep>, Id)>,
    frames: Vec<Frame>,
    /// Frames that are not used up, by the candidates of their next dependency, then by age.
    queue: BTreeSet<(usize, usize)>,
    changes: Vec<Change>,
}

impl State {
    pub(super) fn mark(&self) -> Mark {
        Mark {
            age: self.age,
            changes: self.changes.len(),
            edges: self.edges.len(),
        }
    }

    pub(super) fn go_back(&mut self, mark: Mark) {
        self.age = mark.age;
        self.edges.truncate(mark.edges);
        for change in self.changes.drain(mark.changes..).rev() {
            match change {
                Change::Taken(slot) => self.taken[slot] = None,
                Change::Linked(library) => {
                    self.links.remove(&library);
                }
                Change::Feature(id, feature) => {
                    self.features.get_mut(&id).unwrap().remove(&feature);
                }
                Change::Pushed => {
                    let frame = self.frames.pop().unwrap();
                    if let Some(count) = frame.count() {
                        self.queue.remove(&(count, self.frames.len()));
                    }
                }
                Change::Popped(at) => {
                    let frame = &mut self.frames[at];
                    if let Some(count) = frame.count() {
                        self.queue.remove(&(count, at));
                    }
                    frame.next -= 1;
                    self.queue.insert((frame.count().unwrap(), at));
                }
            }
        }
    }

    pub(super) fn decide(&mut self) {
        self.age += 1;
    }

    pub(super) fn at(&self, slot: usize) -> Option<Id> {
        self.taken.get(slot).copied().flatten().map(|(id, _)| id)
    }

    pub(super) fn take(&mut self, slot: usize, id: Id) {
        if self.taken.len() <= slot {
            self.taken.resize(slot + 1, None);
        }
        self.taken[slot] = Some((id, self.age));
        self.changes.push(Change::Taken(slot));
    }

    /// Notes the package that links `library`, unless there is one: `against` has seen to it that
    /// it is the same.
    pub(super) fn link(&mut self, library: &str, id: Id) {
        if !self.links.contains_key(library) {
            self.links.insert(library.to_string(), id);
            self.changes.push(Change::Linked(library.to_string()));
        }
    }

    pub(super) fn link_member(&mut self, library: &str, member: &Key) {
        self.link(library, ROOT);
        self.members.insert(library.to_string(), member.clone());
    }

    /// What rules `id` out: another version in its slot, or another package that links the same
    /// native library.
    pub(super) fn against(&self, id: Id, packages: &Packages<'_>) -> Option<Id> {
        let listed = packages.get(id);
        let links = listed.entry.links.as_ref();
        let links = links.filter(|library| self.members.get(*library) != Some(&*listed.key));
        let linked = links.and_then(|library| self.links.get(library).copied());
        let in_slot = self.at(listed.slot).filter(|other| *other != id);
        in_slot.or(linked.filter(|other| *other != id))
    }

    pub(super) fn has_features(&self, id: Id, wanted: &[String], with_default: bool) -> bool {
        let none = BTreeSet::new();
        let on = self.features.get(&id).unwrap_or(&none);
        wanted.iter().all(|feature| on.contains(feature))
            && (!with_default || on.contains("default"))
    }

    pub(super) fn turn_on(&mut self, id: Id, features: &BTreeSet<String>) {
        let on = self.features.entry(id).or_default();
        for feature in features {
            if on.insert(feature.clone()) {
                self.changes.push(Change::Feature(id, feature.clone()));
            }
        }
    }

    pub(super) fn push(&mut self, parent: Id, brought: Rc<Brought>) {
        let frame = Frame {
            parent,
            brought,
            next: 0,
            age: self.age,
        };
        if let Some(count) = frame.count() {
            self.queue.insert((count, self.frames.len()));
        }
        self.frames.push(frame);
        self.changes.push(Change::Pushed);
    }

    /// The dependency to answer next: one with the fewest candidates.
    pub(super) fn pop(&mut self) -> Option<Waiting<'_>> {
        let (_, at) = self.queue.pop_first()?;
        let frame = &mut self.frames[at];
        frame.next += 1;
        if let Some(count) = frame.count() {
            self.queue.insert((count, at));
        }
        self.changes.push(Change::Popped(at));
        Some(Waiting {
            parent: frame.parent,
            want: &frame.brought.wants[frame.next - 1],
            since: frame.age,
        })
    }

    pub(super) fn waiting(&self) -> impl Iterator<Item = Waiting<'_>> {
        let frames = self.queue.iter().map(|(_, at)| &self.frames[*at]);
        frames.flat_map(|frame| {
            let left = &frame.brought.wants[frame.next..];
            left.iter().map(|want| Waiting {
                parent: frame.parent,
                want,
                since: frame.age,
            })
        })
    }

    fn age_of(&self, id: Id, packages: &Packages<'_>) -> Option<usize> {
        let taken = self.taken.get(packages.get(id).slot).copied().flatten();
        taken.filter(|(taken, _)| *taken == id).map(|(_, age)| age)
    }

    /// Since when all of `ids` are in the graph.
    pub(super) fn all_since<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a Id>,
        packages: &Packages<'_>,
    ) -> Option<usize> {
        let mut since = 0;
        for id in ids {
            since = since.max(self.age_of(*id, packages)?);
        }
        Some(since)
    }

    pub(super) fn linked_by(&self, library: &str) -> Option<Id> {
        self.links.get(library).copied()
    }

    pub(super) fn all(&self) -> BTreeSet<Id> {
        self.taken.iter().flatten().map(|(id, _)| *id).collect()
    }
}

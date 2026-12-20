// Mitts Build — choose when to build a CMake text index.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::graph::Plan;
use super::super::{classify, direct, portable::Roots};
use super::{Edge, EdgeRecord, Kind, Shared};

// A batch of new objects can saturate a 32-job build on its own.
// Count only the requested graph. This is a scheduling heuristic, not
// part of object identity: every path still runs the original compiler.
const COLD_BATCH: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::adapter::cmake) enum Indexing {
    Disabled,
    Eager,
    OnDemand,
}

impl Indexing {
    pub(in crate::adapter::cmake) fn choose(shared: &Shared<'_>, plan: &Plan) -> Self {
        if shared.store.is_none_or(|store| store.single_pass) {
            return Self::Disabled;
        }
        if shared.roots.is_some() || shared.store.is_some_and(|s| s.mirror.reads()) {
            // Cross-checkout and remote lookups need current compiler inputs.
            return Self::Eager;
        }
        let fresh = plan.edges.iter().filter(|&&i| {
            let edge = &shared.manifest.edges[i];
            classify::edge_kind(edge) == Kind::Compile
                && !shared.previous.contains_key(&edge.outputs[0])
        });
        if fresh.take(COLD_BATCH).count() == COLD_BATCH {
            Self::OnDemand
        } else {
            Self::Eager
        }
    }

    pub(super) fn probe(
        self,
        shared: &Shared<'_>,
        edge: &Edge,
        base: &str,
        previous: Option<&EdgeRecord>,
        portable: Option<&Roots>,
    ) -> ProbeTiming {
        if self == Self::Disabled {
            return ProbeTiming::Skip;
        }
        let manifest = |key: &str| {
            shared
                .store
                .is_some_and(|s| s.ac.get_manifest(key).ok().flatten().is_some())
        };
        // Probe known outputs even in a batch of newly added sources.
        // A different commit may already have stored identical expanded code.
        let known = previous.is_some()
            || manifest(base)
            || portable
                .is_some_and(|_| direct::index(shared, edge).is_none_or(|index| manifest(&index)));
        self.timing(known || shared.store.is_some_and(|s| s.mirror.reads()))
    }

    fn timing(self, known: bool) -> ProbeTiming {
        match (self, known) {
            (Self::Disabled, _) | (Self::OnDemand, false) => ProbeTiming::Skip,
            (_, true) => ProbeTiming::Before,
            (Self::Eager, false) => ProbeTiming::Alongside,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProbeTiming {
    Skip,
    Before,
    Alongside,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_batch_never_disables_lookup_for_known_objects() {
        assert_eq!(Indexing::OnDemand.timing(true), ProbeTiming::Before);
        assert_eq!(Indexing::OnDemand.timing(false), ProbeTiming::Skip);
        assert_eq!(Indexing::Eager.timing(false), ProbeTiming::Alongside);
        assert_eq!(Indexing::Eager.timing(true), ProbeTiming::Before);
        assert_eq!(Indexing::Disabled.timing(true), ProbeTiming::Skip);
    }
}

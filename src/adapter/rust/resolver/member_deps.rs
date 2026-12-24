/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependencies of the workspace members in a lock being written.

use super::super::resolve_graph::Asked;

/// One dependency of a member, before the graph is resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DepSpec {
    /// Another member: its name and version.
    Path((String, String)),
    /// Whatever the graph has for this. A dependency without `path` is one of these also when a
    /// member has its name: only `[patch]` puts a member in the place of a published crate.
    Asked(Asked),
}

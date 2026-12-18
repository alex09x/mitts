/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A reader for the `build.ninja` files CMake generates: every build edge with its command
//! and paths evaluated the way Ninja evaluates them.

pub mod lex;
mod parse;
mod paths;

#[cfg(test)]
mod tests;

pub use parse::{load, parse_str};
pub use paths::{canonicalize, shell_escape};

use std::collections::BTreeMap;

/// One `build` statement, evaluated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edge {
    pub rule: String,
    /// Explicit outputs, then implicit ones (`| out`): `explicit_outputs` tells them apart.
    pub outputs: Vec<String>,
    pub explicit_outputs: usize,
    pub inputs: Vec<String>,
    pub explicit_inputs: usize,
    /// Explicit plus implicit inputs come first; order-only ones (`|| dep`) follow.
    pub implicit_end: usize,
    pub command: String,
    pub description: String,
    pub depfile: String,
    pub deps: String,
    pub pool: String,
    pub restat: bool,
    pub generator: bool,
    pub rspfile: String,
    pub rspfile_content: String,
    pub dyndep: String,
    /// Edge-level bindings, evaluated (CMake puts `PRE_LINK`, `POST_BUILD`, ... here).
    pub bindings: BTreeMap<String, String>,
}

impl Edge {
    pub fn is_phony(&self) -> bool {
        self.rule == "phony"
    }

    /// Explicit and implicit inputs: the files whose content the outputs depend on.
    pub fn data_inputs(&self) -> &[String] {
        &self.inputs[..self.implicit_end]
    }

    pub fn order_only_inputs(&self) -> &[String] {
        &self.inputs[self.implicit_end..]
    }
}

/// Everything read from a top-level `build.ninja` and the files it includes.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub edges: Vec<Edge>,
    pub defaults: Vec<String>,
    /// Pool depths; `console` (depth 1) is always present.
    pub pools: BTreeMap<String, usize>,
    /// The `builddir` of the top-level file, if set.
    pub builddir: Option<String>,
    /// Every manifest file read, relative to the build directory, top first.
    pub files: Vec<String>,
}

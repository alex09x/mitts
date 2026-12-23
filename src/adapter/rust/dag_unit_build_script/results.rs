/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a package's build script comes to is settled once per build.
//!
//! Every unit of a package needs it: the library, its unit tests, each executable of `tests/`.
//! To take a recorded result Mitts compares all files the script watches. Each unit did that,
//! and when the script watches a file that is not there, for which no recorded result holds,
//! each did it twice: with `rerun-if-changed=src` and 361 test executables a build that had
//! nothing to compile read every source file 760 times.

use crate::adapter::rust::build_script_directives::BuildScriptDirectives;
use crate::adapter::rust::build_script_purity::BuildScriptPurity;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// The script's directives and the key its result is recorded under.
type Settled = (BuildScriptDirectives, Option<String>);

/// The results of this build, by what a unit asks for.
#[derive(Default)]
pub struct ScriptResults {
    slots: Mutex<HashMap<String, Slot>>,
    purity: Mutex<HashMap<String, BuildScriptPurity>>,
}

/// One result. The unit that comes first holds it while it looks for the result or runs the
/// script; the others wait.
#[derive(Clone, Default)]
pub(crate) struct Slot(Arc<Mutex<Option<Settled>>>);

impl ScriptResults {
    pub(crate) fn slot(&self, request: &str) -> Slot {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.entry(request.to_string()).or_default().clone()
    }

    /// What `assess` says of the files a script left in the store, asked once for all units
    /// that compile against them (`of` names the files and what they are held against).
    pub(crate) fn purity(
        &self,
        of: &str,
        assess: impl FnOnce() -> Option<BuildScriptPurity>,
    ) -> Option<BuildScriptPurity> {
        let known = || self.purity.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(purity) = known().get(of) {
            return Some(purity.clone());
        }
        let purity = assess()?;
        known().insert(of.to_string(), purity.clone());
        Some(purity)
    }
}

impl Slot {
    pub(crate) fn hold(&self) -> MutexGuard<'_, Option<Settled>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts explain --snapshot FILE` saves what goes into every unit's cache key; `--compare
//! FILE` lines a saved snapshot up with the current plan and says, per unit, whether the key
//! is the same (the artifact can be reused) or which features, flags, sources or dependencies
//! made it change.

use crate::adapter::rust::key::UnitKeyDeriver;
use crate::adapter::{EffectivePlanExplanation, RustBuildOptions};
use anstream::{print, println};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The inputs of every unit's cache key for one plan.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KeySnapshot {
    pub toolchain: String,
    pub target: String,
    pub profile: String,
    pub units: BTreeMap<String, UnitInputs>,
}

/// One unit's key and what it was derived from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UnitInputs {
    pub key: String,
    pub features: Vec<String>,
    pub flags: Vec<String>,
    /// Tracked source and input files with their content hashes.
    pub sources: BTreeMap<String, String>,
    pub dependencies: Vec<String>,
}

/// How one unit's key compares with the snapshot.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UnitChange {
    pub unit: String,
    /// `same`, `changed`, `added` or `removed`.
    pub status: &'static str,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Comparison {
    /// Differences that apply to every unit: toolchain, target, profile.
    pub plan: Vec<String>,
    pub units: Vec<UnitChange>,
}

const LISTED: usize = 5;

impl KeySnapshot {
    pub fn capture(explanation: &EffectivePlanExplanation, deriver: &UnitKeyDeriver) -> Self {
        let units = explanation
            .units
            .iter()
            .filter_map(|unit| {
                let id = unit.unit_id();
                let key = deriver.initial_base_keys.get(&id)?.clone();
                let mut features = unit.features.clone();
                features.sort();
                let mut dependencies = unit.dependencies.clone();
                dependencies.sort();
                let inputs = UnitInputs {
                    key,
                    features,
                    flags: deriver.flags_by_unit.get(&id).cloned().unwrap_or_default(),
                    sources: deriver
                        .inputs_by_unit
                        .get(&id)
                        .map(|v| v.iter().cloned().collect())
                        .unwrap_or_default(),
                    dependencies,
                };
                Some((id, inputs))
            })
            .collect();
        KeySnapshot {
            toolchain: deriver.toolchain_version.clone(),
            target: deriver.target_triple.clone(),
            profile: deriver.profile.clone(),
            units,
        }
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))
    }

    pub fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| {
            format!(
                "{} is not a snapshot written by `mitts explain --snapshot`",
                path.display()
            )
        })
    }
}

fn set_diff<'a>(old: &'a [String], new: &'a [String]) -> (Vec<&'a str>, Vec<&'a str>) {
    let old_set: BTreeSet<&str> = old.iter().map(String::as_str).collect();
    let new_set: BTreeSet<&str> = new.iter().map(String::as_str).collect();
    let added = new_set.difference(&old_set).copied().collect();
    let removed = old_set.difference(&new_set).copied().collect();
    (added, removed)
}

fn listed(items: &[&str]) -> String {
    let mut text = items
        .iter()
        .take(LISTED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > LISTED {
        text.push_str(&format!(" and {} more", items.len() - LISTED));
    }
    text
}

fn push_set(reasons: &mut Vec<String>, what: &str, old: &[String], new: &[String]) {
    let (added, removed) = set_diff(old, new);
    if !added.is_empty() {
        reasons.push(format!("{what} added: {}", listed(&added)));
    }
    if !removed.is_empty() {
        reasons.push(format!("{what} removed: {}", listed(&removed)));
    }
}

fn unit_reasons(id: &str, old: &KeySnapshot, new: &KeySnapshot) -> Vec<String> {
    let (was, now) = (&old.units[id], &new.units[id]);
    let mut reasons = Vec::new();
    push_set(&mut reasons, "features", &was.features, &now.features);
    push_set(
        &mut reasons,
        "dependencies",
        &was.dependencies,
        &now.dependencies,
    );
    let rekeyed: Vec<&str> = now
        .dependencies
        .iter()
        .filter(|dep| match (old.units.get(*dep), new.units.get(*dep)) {
            (Some(a), Some(b)) => a.key != b.key,
            _ => false,
        })
        .map(String::as_str)
        .collect();
    if !rekeyed.is_empty() {
        reasons.push(format!("dependencies with a new key: {}", listed(&rekeyed)));
    }
    push_set(&mut reasons, "key flags", &was.flags, &now.flags);
    let edited: Vec<&str> = now
        .sources
        .iter()
        .filter(|(path, hash)| was.sources.get(*path).is_some_and(|h| h != *hash))
        .map(|(path, _)| path.as_str())
        .collect();
    if !edited.is_empty() {
        reasons.push(format!("sources changed: {}", listed(&edited)));
    }
    let old_paths: Vec<String> = was.sources.keys().cloned().collect();
    let new_paths: Vec<String> = now.sources.keys().cloned().collect();
    push_set(&mut reasons, "sources", &old_paths, &new_paths);
    if reasons.is_empty() {
        reasons.push("an input outside this snapshot changed".to_string());
    }
    reasons
}

pub fn compare(old: &KeySnapshot, new: &KeySnapshot) -> Comparison {
    let mut plan = Vec::new();
    for (what, a, b) in [
        ("toolchain", &old.toolchain, &new.toolchain),
        ("target", &old.target, &new.target),
        ("profile", &old.profile, &new.profile),
    ] {
        if a != b {
            plan.push(format!("{what}: {a} -> {b}"));
        }
    }
    let ids: BTreeSet<&String> = old.units.keys().chain(new.units.keys()).collect();
    let units = ids
        .into_iter()
        .map(|id| {
            let (status, reasons) = match (old.units.get(id), new.units.get(id)) {
                (Some(a), Some(b)) if a.key == b.key => ("same", Vec::new()),
                (Some(_), Some(_)) => ("changed", unit_reasons(id, old, new)),
                (None, _) => ("added", Vec::new()),
                (_, None) => ("removed", Vec::new()),
            };
            UnitChange {
                unit: id.clone(),
                status,
                reasons,
            }
        })
        .collect();
    Comparison { plan, units }
}

/// Handles `--snapshot` and `--compare`. Returns true when the comparison was printed in
/// place of the plan.
pub fn run(
    snapshot: Option<&Path>,
    compare_with: Option<&Path>,
    json: bool,
    opt: &RustBuildOptions,
    explanation: &EffectivePlanExplanation,
) -> Result<bool> {
    if snapshot.is_none() && compare_with.is_none() {
        return Ok(false);
    }
    // Read the old snapshot first: the same file may be named for both options.
    let old = compare_with.map(KeySnapshot::read).transpose()?;
    let deriver = crate::adapter::rust::key::derive_unit_action_key_context(opt, explanation)?;
    let current = KeySnapshot::capture(explanation, &deriver);
    if let Some(path) = snapshot {
        current.write(path)?;
    }
    let (Some(old), Some(base)) = (old, compare_with) else {
        return Ok(false);
    };
    let comparison = compare(&old, &current);
    if json {
        println!("{}", serde_json::to_string_pretty(&comparison)?);
    } else {
        print!("{}", render(&comparison, base));
    }
    Ok(true)
}

pub fn render(comparison: &Comparison, against: &Path) -> String {
    let count = |s: &str| comparison.units.iter().filter(|u| u.status == s).count();
    let mut out = format!(
        "Compared with {}: {} same key (reusable), {} changed, {} added, {} removed\n",
        against.display(),
        count("same"),
        count("changed"),
        count("added"),
        count("removed")
    );
    for line in &comparison.plan {
        out.push_str(&format!("  plan     {line}\n"));
    }
    for unit in &comparison.units {
        out.push_str(&format!("  {:<8} {}\n", unit.status, unit.unit));
        for reason in &unit.reasons {
            out.push_str(&format!("           {reason}\n"));
        }
    }
    out
}

#[cfg(test)]
#[path = "explain_compare_tests.rs"]
mod tests;

/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The part of the Ninja graph a build needs: the edges that produce the requested targets
//! and everything they read, with the edges each one waits for.

use super::ninja::{canonicalize, Manifest};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Default)]
pub struct Plan {
    /// Wanted edges, by index into the manifest.
    pub edges: Vec<usize>,
    /// For each wanted edge, the wanted edges that must finish first.
    pub waits_for: HashMap<usize, Vec<usize>>,
    /// The reverse of `waits_for`.
    pub unblocks: HashMap<usize, Vec<usize>>,
}

/// Which edge writes each path.
pub fn producers(manifest: &Manifest) -> Result<HashMap<String, usize>> {
    let mut map = HashMap::new();
    for (index, edge) in manifest.edges.iter().enumerate() {
        for output in &edge.outputs {
            if map.insert(output.clone(), index).is_some() {
                bail!("multiple rules generate {output}");
            }
        }
    }
    Ok(map)
}

/// The targets to build: the ones asked for, else the manifest's defaults, else every path
/// no edge reads.
pub fn targets(manifest: &Manifest, requested: &[String]) -> Vec<String> {
    if !requested.is_empty() {
        return requested.iter().map(|t| canonicalize(t)).collect();
    }
    if !manifest.defaults.is_empty() {
        return manifest.defaults.clone();
    }
    let read: HashSet<&String> = manifest.edges.iter().flat_map(|e| &e.inputs).collect();
    manifest
        .edges
        .iter()
        .flat_map(|e| &e.outputs)
        .filter(|o| !read.contains(o))
        .cloned()
        .collect()
}

pub fn plan(
    manifest: &Manifest,
    producers: &HashMap<String, usize>,
    targets: &[String],
    build_dir: &Path,
) -> Result<Plan> {
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    // 0: enter, 1: inputs visited (post-order), with a path stack for cycle reports.
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut on_path = HashSet::new();
    for target in targets {
        match producers.get(target) {
            Some(&edge) => stack.push((edge, false)),
            None if build_dir.join(target).exists() => continue,
            None => bail!("unknown target '{target}'"),
        }
        while let Some((edge, done)) = stack.pop() {
            if done {
                on_path.remove(&edge);
                if seen.insert(edge) {
                    plan.edges.push(edge);
                }
                continue;
            }
            if seen.contains(&edge) {
                continue;
            }
            if !on_path.insert(edge) {
                bail!(
                    "dependency cycle through {}",
                    manifest.edges[edge].outputs[0]
                );
            }
            stack.push((edge, true));
            let mut waits = Vec::new();
            for input in &manifest.edges[edge].inputs {
                if let Some(&producer) = producers.get(input) {
                    if !waits.contains(&producer) {
                        waits.push(producer);
                    }
                    if !seen.contains(&producer) {
                        if on_path.contains(&producer) {
                            bail!("dependency cycle through {input}");
                        }
                        stack.push((producer, false));
                    }
                }
            }
            plan.waits_for.insert(edge, waits);
        }
    }
    for (&edge, waits) in &plan.waits_for {
        for &w in waits {
            plan.unblocks.entry(w).or_default().push(edge);
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::{plan, producers, targets};
    use crate::adapter::cmake::ninja::parse_str;
    use std::path::Path;

    #[test]
    fn plan_orders_producers_first_and_finds_cycles() {
        let m = parse_str(
            "rule r\n  command = x\nbuild a.o: r a.c\nbuild b.o: r b.c || gen.h\n\
             build gen.h: r\nbuild app: r a.o b.o\nbuild other: r\nbuild all: phony app\ndefault all\n",
        )
        .unwrap();
        let p = producers(&m).unwrap();
        let t = targets(&m, &[]);
        assert_eq!(t, ["all"]);
        let plan = plan(&m, &p, &t, Path::new("/nonexistent")).unwrap();
        let pos = |out: &str| {
            plan.edges
                .iter()
                .position(|&e| m.edges[e].outputs[0] == out)
                .unwrap()
        };
        assert!(pos("gen.h") < pos("b.o") && pos("b.o") < pos("app") && pos("app") < pos("all"));
        assert!(!plan.edges.iter().any(|&e| m.edges[e].outputs[0] == "other"));

        let cyclic = parse_str("rule r\n  command = x\nbuild a: r b\nbuild b: r a\n").unwrap();
        let p = producers(&cyclic).unwrap();
        assert!(super::plan(&cyclic, &p, &["a".into()], Path::new("/x")).is_err());
        assert!(super::plan(
            &m,
            &producers(&m).unwrap(),
            &["nope".into()],
            Path::new("/x")
        )
        .is_err());
    }
}

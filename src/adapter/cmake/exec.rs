/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Runs a planned part of the graph: each edge starts when the edges it waits for are done,
//! within the job limit and the depth of its pool, and the first failure stops new starts.

use super::graph::Plan;
use super::job::{self, Done, Outcome, Shared};
use super::state::EdgeRecord;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::time::Instant;

#[derive(Debug, Default, Clone, Copy)]
pub struct Counts {
    pub ran: usize,
    pub restored: usize,
    pub up_to_date: usize,
    pub failed: usize,
}

pub struct Report {
    pub counts: Counts,
    pub records: HashMap<String, EdgeRecord>,
}

pub fn run(shared: &Shared<'_>, plan: &Plan, jobs: usize, verbose: u8) -> Report {
    let manifest = shared.manifest;
    let mut waiting: HashMap<usize, usize> = plan
        .edges
        .iter()
        .map(|&e| (e, plan.waits_for.get(&e).map_or(0, Vec::len)))
        .collect();
    let mut ready: VecDeque<usize> = plan
        .edges
        .iter()
        .copied()
        .filter(|e| waiting[e] == 0)
        .collect();
    let total = plan
        .edges
        .iter()
        .filter(|&&e| !manifest.edges[e].is_phony())
        .count();
    let mut in_pool: HashMap<String, usize> = HashMap::new();
    let mut running = 0usize;
    let mut finished = 0usize;
    let mut stop = false;
    let mut report = Report {
        counts: Counts::default(),
        records: HashMap::new(),
    };
    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<(usize, Done)>();
    std::thread::scope(|scope| {
        loop {
            // Start what may start.
            let mut deferred = VecDeque::new();
            while !stop && running < jobs.max(1) {
                let Some(edge_index) = ready.pop_front() else {
                    break;
                };
                let edge = &manifest.edges[edge_index];
                if edge.is_phony() {
                    // Nothing to run: its consumers may go at once.
                    complete(edge_index, plan, &mut waiting, &mut ready);
                    continue;
                }
                let pool = edge.pool.clone();
                let depth = if pool.is_empty() {
                    usize::MAX
                } else {
                    manifest.pools.get(&pool).copied().unwrap_or(usize::MAX)
                };
                let used = in_pool.entry(pool).or_default();
                if *used >= depth {
                    deferred.push_back(edge_index);
                    continue;
                }
                *used += 1;
                running += 1;
                let tx = tx.clone();
                scope.spawn(move || {
                    let done = job::process(shared, edge_index);
                    let _ = tx.send((edge_index, done));
                });
            }
            ready.extend(deferred);
            if running == 0 {
                break;
            }
            let Ok((edge_index, done)) = rx.recv() else {
                break;
            };
            running -= 1;
            let edge = &manifest.edges[edge_index];
            if let Some(used) = in_pool.get_mut(&edge.pool) {
                *used = used.saturating_sub(1);
            }
            finished += 1;
            let tag = match done.outcome {
                Outcome::UpToDate => {
                    report.counts.up_to_date += 1;
                    None
                }
                Outcome::Restored => {
                    report.counts.restored += 1;
                    Some("cached")
                }
                Outcome::Ran => {
                    report.counts.ran += 1;
                    Some("")
                }
                Outcome::Failed => {
                    report.counts.failed += 1;
                    stop = true;
                    Some("")
                }
            };
            if let Some(tag) = tag {
                let label = if edge.description.is_empty() {
                    &edge.command
                } else {
                    &edge.description
                };
                let suffix = if tag.is_empty() {
                    String::new()
                } else {
                    format!(" ({tag})")
                };
                println!("[{finished}/{total}] {label}{suffix}");
                if verbose > 0 && done.outcome == Outcome::Ran {
                    println!("      {}", shared.effective_edge(edge_index).command);
                }
                if verbose > 0 {
                    if let Some(why) = &done.uncached {
                        println!("      uncached: {why}");
                    }
                }
            }
            if !done.log.is_empty() {
                print!("{}", done.log);
                if !done.log.ends_with('\n') {
                    println!();
                }
            }
            if let Some(record) = done.record {
                report.records.insert(edge.outputs[0].clone(), record);
            }
            if done.outcome != Outcome::Failed {
                complete(edge_index, plan, &mut waiting, &mut ready);
            }
        }
    });
    if verbose > 0 {
        eprintln!(
            "      graph executed in {:.2} s",
            started.elapsed().as_secs_f64()
        );
    }
    report
}

fn complete(
    edge: usize,
    plan: &Plan,
    waiting: &mut HashMap<usize, usize>,
    ready: &mut VecDeque<usize>,
) {
    for &next in plan.unblocks.get(&edge).into_iter().flatten() {
        if let Some(count) = waiting.get_mut(&next) {
            *count -= 1;
            if *count == 0 {
                ready.push_back(next);
            }
        }
    }
}

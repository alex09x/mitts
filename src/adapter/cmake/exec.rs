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
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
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

type Ready = BinaryHeap<(u64, Reverse<usize>, usize)>;

// Prefer measured durations. On a first build use file length to order
// unmeasured compiles among themselves, without comparing bytes to time.
fn priority(previous: Option<&EdgeRecord>, size: impl FnOnce() -> u64) -> u64 {
    const MEASURED: u64 = 1 << 63;
    match previous.and_then(|record| record.compile_us) {
        Some(us) => MEASURED + us.min(MEASURED - 2),
        None => size().min(MEASURED - 1),
    }
}

pub fn run(shared: &Shared<'_>, plan: &Plan, jobs: usize, verbose: u8) -> Report {
    let manifest = shared.manifest;
    let mut waiting: HashMap<usize, usize> = plan
        .edges
        .iter()
        .map(|&e| (e, plan.waits_for.get(&e).map_or(0, Vec::len)))
        .collect();
    let mut sequence = 0;
    let mut enqueue = |ready: &mut Ready, index: usize| {
        let edge = &manifest.edges[index];
        let score = if jobs <= 1 {
            0
        } else if edge.is_phony() {
            u64::MAX
        } else if super::classify::edge_kind(edge) == super::classify::Kind::Compile {
            let previous = shared.previous.get(&edge.outputs[0]);
            priority(previous, || {
                edge.inputs
                    .first()
                    .and_then(|s| shared.build_dir.join(s).metadata().ok())
                    .map_or(0, |m| m.len())
            })
        } else {
            0
        };
        ready.push((score, Reverse(sequence), index));
        sequence += 1;
    };
    let mut ready = Ready::new();
    for &index in &plan.edges {
        if waiting[&index] == 0 {
            enqueue(&mut ready, index);
        }
    }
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
            let mut deferred = Vec::new();
            while !stop && running < jobs.max(1) {
                let Some(item @ (_, _, edge_index)) = ready.pop() else {
                    break;
                };
                let edge = &manifest.edges[edge_index];
                if edge.is_phony() {
                    // Nothing to run: its consumers may go at once.
                    complete(edge_index, plan, &mut waiting, |i| enqueue(&mut ready, i));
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
                    deferred.push(item);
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
                Outcome::Preprocessed => {
                    report.counts.restored += 1;
                    Some("preprocessed")
                }
                Outcome::Direct => {
                    report.counts.restored += 1;
                    Some("direct portable")
                }
                Outcome::Portable => {
                    report.counts.restored += 1;
                    Some("portable")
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
                    let effective = shared.effective_edge(edge_index);
                    let mapped = shared
                        .roots
                        .as_ref()
                        .and_then(|roots| roots.apply(effective));
                    println!("      {}", mapped.as_ref().unwrap_or(effective).command);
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
                complete(edge_index, plan, &mut waiting, |i| enqueue(&mut ready, i));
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
    mut enqueue: impl FnMut(usize),
) {
    for &next in plan.unblocks.get(&edge).into_iter().flatten() {
        if let Some(count) = waiting.get_mut(&next) {
            *count -= 1;
            if *count == 0 {
                enqueue(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_ready_compile_first_with_fifo_ties() {
        let known = EdgeRecord {
            compile_us: Some(10),
            ..Default::default()
        };
        let mut queue = Ready::new();
        for (i, bytes) in [3, 17, 17].into_iter().enumerate() {
            queue.push((priority(None, || bytes), Reverse(i), i));
        }
        queue.push((priority(Some(&known), || unreachable!()), Reverse(3), 3));
        for i in [3, 1, 2, 0] {
            assert_eq!(queue.pop().unwrap().2, i);
        }
    }

    #[test]
    fn a_job_is_not_ready_until_its_last_input_finishes() {
        let mut plan = Plan::default();
        plan.unblocks.insert(0, vec![2]);
        plan.unblocks.insert(1, vec![2]);
        let mut waiting = HashMap::from([(2, 2)]);
        let mut ready = vec![];
        complete(1, &plan, &mut waiting, |i| ready.push(i));
        assert!(ready.is_empty());
        complete(0, &plan, &mut waiting, |i| ready.push(i));
        assert_eq!(ready, [2]);
    }
}

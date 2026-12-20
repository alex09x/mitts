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

mod generated;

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

// Estimated time of one edge, in microseconds: a measured compile, else
// its source length as a stand-in; fixed guesses for the other kinds.
fn cost(shared: &Shared<'_>, index: usize) -> u64 {
    let edge = &shared.manifest.edges[index];
    if edge.is_phony() {
        return 0;
    }
    match super::classify::edge_kind(edge) {
        super::classify::Kind::Compile => {
            let previous = shared.previous.get(&edge.outputs[0]);
            previous.and_then(|r| r.compile_us).unwrap_or_else(|| {
                let size = edge
                    .inputs
                    .first()
                    .and_then(|s| shared.build_dir.join(s).metadata().ok())
                    .map_or(0, |m| m.len());
                size.saturating_mul(40)
            })
        }
        super::classify::Kind::Link => 2_000_000,
        super::classify::Kind::Archive => 200_000,
        _ => 300_000,
    }
}

// The longest estimated path from each edge to the end of the plan. Starting
// the edges with the longest remaining chain first keeps the workers busy
// to the end; ordering by own size alone left code generators and the links
// they unblock behind hundreds of ready compiles.
fn critical_paths(shared: &Shared<'_>, plan: &Plan) -> HashMap<usize, u64> {
    let mut paths: HashMap<usize, u64> = HashMap::with_capacity(plan.edges.len());
    for &start in &plan.edges {
        let mut stack = vec![(start, false)];
        while let Some((edge, expanded)) = stack.pop() {
            if paths.contains_key(&edge) {
                continue;
            }
            let next = plan
                .unblocks
                .get(&edge)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if expanded {
                let tail = next.iter().filter_map(|n| paths.get(n)).max().copied();
                paths.insert(edge, cost(shared, edge).saturating_add(tail.unwrap_or(0)));
            } else {
                stack.push((edge, true));
                stack.extend(
                    next.iter()
                        .filter(|n| !paths.contains_key(n))
                        .map(|&n| (n, false)),
                );
            }
        }
    }
    paths
}

pub fn run(shared: &Shared<'_>, plan: &Plan, jobs: usize, verbose: u8) -> Report {
    let manifest = shared.manifest;
    let paths = if jobs > 1 {
        critical_paths(shared, plan)
    } else {
        HashMap::new()
    };
    let mut waiting: HashMap<usize, usize> = plan
        .edges
        .iter()
        .map(|&e| (e, plan.waits_for.get(&e).map_or(0, Vec::len)))
        .collect();
    let generated = jobs > 1
        && plan.edges.iter().any(|i| {
            manifest.edges[*i]
                .outputs
                .iter()
                .any(|out| out.ends_with(".inc"))
        });
    let mut sequence = 0;
    let mut enqueue = |ready: &mut Ready, index: usize| {
        let edge = &manifest.edges[index];
        let score = if jobs <= 1 {
            0
        } else if edge.is_phony() {
            u64::MAX
        } else {
            let tail = paths.get(&index).copied().unwrap_or(0);
            if generated {
                tail.saturating_add(generated::bonus(shared, index))
            } else {
                tail
            }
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
    fn a_small_source_can_have_a_large_generated_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("tiny.cc"), "#include \"table.inc\"\n").unwrap();
        std::fs::write(path.join("normal.cc"), vec![b' '; 4096]).unwrap();
        let manifest = super::super::ninja::parse_str(
            "rule CXX_COMPILER__demo\n  command = c++ -c $in -o $out\n\
             rule gen\n  command = gen $out\n\
             build table.inc: gen\n\
             build tiny.o: CXX_COMPILER__demo tiny.cc || table.inc\n\
             build normal.o: CXX_COMPILER__demo normal.cc\n\
             build all: phony tiny.o normal.o\n",
        )
        .unwrap();
        let producers = super::super::graph::producers(&manifest).unwrap();
        let plan = super::super::graph::plan(&manifest, &producers, &["all".into()], path).unwrap();
        let shared = Shared {
            roots: None,
            linker: None,
            manifest: &manifest,
            producers: &producers,
            build_dir: path,
            store: None,
            hasher: &Default::default(),
            previous: &HashMap::new(),
            console: false,
            trusted: &Default::default(),
        };
        let paths = critical_paths(&shared, &plan);
        let tiny = producers["tiny.o"];
        let normal = producers["normal.o"];
        assert!(paths[&tiny] < paths[&normal]);
        assert_eq!(generated::bonus(&shared, tiny), 0);
        std::fs::write(path.join("table.inc"), vec![b' '; 150_000]).unwrap();
        assert!(paths[&tiny] + generated::bonus(&shared, tiny) > paths[&normal]);
        let measured = HashMap::from([(
            "tiny.o".to_string(),
            EdgeRecord {
                compile_us: Some(123),
                ..Default::default()
            },
        )]);
        let known = Shared {
            previous: &measured,
            ..shared
        };
        assert_eq!(generated::bonus(&known, tiny), 0);
        assert_eq!(cost(&known, tiny), 123);
    }

    #[test]
    fn a_generator_that_unblocks_compiles_goes_before_a_free_compile() {
        let manifest = super::super::ninja::parse_str(
            "rule cc\n  command = cc $in -o $out\nrule gen\n  command = gen $out\n\
             rule link\n  command = c++ $in -o $out\n\
             build gen.inc: gen\nbuild a.o: cc a.c || gen.inc\nbuild b.o: cc b.c\n\
             build app: link a.o b.o\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let producers = super::super::graph::producers(&manifest).unwrap();
        let plan =
            super::super::graph::plan(&manifest, &producers, &["app".into()], dir.path()).unwrap();
        let hasher = super::super::hasher::Hasher::default();
        let previous = HashMap::new();
        let none = std::collections::HashSet::new();
        let shared = Shared {
            roots: None,
            linker: None,
            manifest: &manifest,
            producers: &producers,
            build_dir: dir.path(),
            store: None,
            hasher: &hasher,
            previous: &previous,
            console: false,
            trusted: &none,
        };
        let paths = critical_paths(&shared, &plan);
        let at = |out: &str| paths[&producers[out]];
        assert!(at("gen.inc") > at("b.o"));
        assert!(at("a.o") >= at("b.o"));
        assert!(at("app") <= at("a.o"));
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

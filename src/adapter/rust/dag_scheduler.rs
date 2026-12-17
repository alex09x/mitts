/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::{Condvar, Mutex};
use std::time::SystemTime;

/// Locking mode for executing a compilation unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Non-blocking try-lock: if locked by another concurrent process, return Contested immediately
    TryLock,
    /// Blocking lock: wait on kernel flock until the lock is acquired, then use double-checked cache restore
    Blocking,
}

/// Status returned by a unit execution attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitExecutionStatus {
    /// Unit was successfully compiled or restored from cache.
    Success,
    /// Unit lock is currently held by another concurrent process.
    Contested,
}

/// A lightweight, deterministic pseudo-random number generator (SplitMix64)
/// used for cross-process wave randomization and work-stealing jitter without external dependencies.
pub struct FastPrng(u64);

impl FastPrng {
    pub fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x853c49e6748fea9b } else { seed })
    }

    pub fn from_env() -> Self {
        let pid = std::process::id() as u64;
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1234567);
        let seed = pid.wrapping_mul(0x517cc1b727220a95) ^ nanos;
        Self::new(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    /// In-place Fisher-Yates shuffle.
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }
}

/// Thread-safe cooperative work queue for executing a topological wave.
pub struct WaveWorkQueue {
    state: Mutex<QueueState>,
    cvar: Condvar,
}

enum ReadyQueue {
    Fifo(VecDeque<String>),
    Ranked {
        priority: HashMap<String, usize>,
        heap: BinaryHeap<(usize, Reverse<usize>, String)>,
        sequence: usize,
    },
}

impl From<Vec<String>> for ReadyQueue {
    fn from(units: Vec<String>) -> Self {
        Self::Fifo(units.into())
    }
}

impl ReadyQueue {
    fn set_priorities(&mut self, priority: HashMap<String, usize>) {
        let Self::Fifo(units) = self else { return };
        let sequence = units.len();
        let heap = units
            .drain(..)
            .enumerate()
            .map(|(i, id)| {
                (
                    priority.get(&id).copied().unwrap_or_default(),
                    Reverse(i),
                    id,
                )
            })
            .collect();
        *self = Self::Ranked {
            priority,
            heap,
            sequence,
        };
    }

    fn push(&mut self, id: String) {
        match self {
            Self::Fifo(queue) => queue.push_back(id),
            Self::Ranked {
                priority,
                heap,
                sequence,
            } => {
                let rank = priority.get(&id).copied().unwrap_or_default();
                heap.push((rank, Reverse(*sequence), id));
                *sequence += 1;
            }
        }
    }

    fn pop(&mut self) -> Option<String> {
        match self {
            Self::Fifo(queue) => queue.pop_front(),
            Self::Ranked { heap, .. } => heap.pop().map(|(_, _, id)| id),
        }
    }

    fn skip(&mut self, skipped: &HashSet<String>) {
        match self {
            Self::Fifo(queue) => queue.retain(|id| !skipped.contains(id)),
            Self::Ranked { heap, .. } => heap.retain(|(_, _, id)| !skipped.contains(id)),
        }
    }
}

struct QueueState {
    pending: ReadyQueue,
    contested: VecDeque<String>,
    in_flight: usize,
    completed_count: usize,
    total_count: usize,
    fatal_error: Option<String>,
    has_failed: bool,
    /// Units handed to a worker at least once. A dispatched unit finishes by itself and is never skipped.
    dispatched: HashSet<String>,
    /// Units that will not run because a unit they depend on failed (`--keep-going`).
    skipped: HashSet<String>,
    /// Every unit that depends on a failed unit, whether or not it was skipped yet.
    failed_dependents: HashSet<String>,
    /// Errors of failed units that did not stop the build (`--keep-going`).
    unit_errors: Vec<String>,
    keep_going: bool,
}

impl WaveWorkQueue {
    /// Start dependencies on long chains early. Keep randomized ties between
    /// initial leaves and FIFO order between newly ready peers of equal depth.
    pub(super) fn for_dag(dag: &super::dag::CompilationDag, rank: bool) -> anyhow::Result<Self> {
        let queue = Self::with_total(dag.leaf_ids().to_vec(), dag.len());
        // from_explanation already checked the graph for cycles. Only the
        // macOS queue needs the waves again to rank the ready work.
        if !rank {
            return Ok(queue);
        }
        let waves = dag.topological_waves()?;
        let mut priorities = HashMap::with_capacity(dag.len());
        for id in waves.into_iter().rev().flatten() {
            let node = dag.get_node(&id).expect("wave contains a DAG node");
            let depth = node
                .dependents
                .iter()
                .filter_map(|next| priorities.get(next))
                .max()
                .copied()
                .unwrap_or(0);
            priorities.insert(id, depth + 1);
        }
        queue.state_lock().pending.set_priorities(priorities);
        Ok(queue)
    }

    /// Creates a dynamic work queue with initial ready units and total DAG count.
    pub fn with_total(mut initial_ready: Vec<String>, total_count: usize) -> Self {
        if initial_ready.len() > 1 {
            let mut rng = FastPrng::from_env();
            rng.shuffle(&mut initial_ready);
        }
        Self {
            state: Mutex::new(QueueState {
                pending: initial_ready.into(),
                contested: VecDeque::new(),
                in_flight: 0,
                completed_count: 0,
                total_count,
                fatal_error: None,
                has_failed: false,
                dispatched: HashSet::new(),
                skipped: HashSet::new(),
                failed_dependents: HashSet::new(),
                unit_errors: Vec::new(),
                keep_going: false,
            }),
            cvar: Condvar::new(),
        }
    }

    /// Makes a failed unit skip only the units that depend on it instead of stopping the build.
    pub fn keep_going(self, enabled: bool) -> Self {
        self.state_lock().keep_going = enabled;
        self
    }

    /// Creates a new queue for a topological wave, randomizing unit order for cross-process concurrency.
    pub fn new(units: Vec<String>) -> Self {
        let total_count = units.len();
        Self::with_total(units, total_count)
    }

    /// Dynamically pushes a newly unlocked unit whose dependencies are satisfied into the ready queue.
    pub fn push_ready(&self, unit_id: String) {
        let mut state = self.state_lock();
        if !state.has_failed && state.fatal_error.is_none() && !state.skipped.contains(&unit_id) {
            state.pending.push(unit_id);
            self.cvar.notify_one();
        }
    }

    fn state_lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Fetches the next unit to work on. Blocks on condvar if all currently available work is in flight.
    /// Returns `None` when all units are completed or a fatal error occurred.
    pub fn pop_work(&self) -> Option<(String, LockMode)> {
        let mut state = self.state_lock();
        loop {
            if state.has_failed
                || state.fatal_error.is_some()
                || state.completed_count >= state.total_count
            {
                return None;
            }

            // 1. Fresh unattempted units: TryLock mode to avoid blocking if another process holds it
            if let Some(unit_id) = state.pending.pop() {
                state.dispatched.insert(unit_id.clone());
                state.in_flight += 1;
                return Some((unit_id, LockMode::TryLock));
            }

            // 2. All fresh units attempted; retry contested units in Blocking mode
            if let Some(unit_id) = state.contested.pop_front() {
                state.in_flight += 1;
                return Some((unit_id, LockMode::Blocking));
            }

            // 3. No units available right now, but other local threads are still working
            if state.in_flight > 0 {
                state = self.cvar.wait(state).unwrap_or_else(|p| p.into_inner());
            } else {
                return None;
            }
        }
    }

    /// Marks a unit as successfully completed.
    /// Records a finished unit. Dependents it made ready were pushed (and one waiter woken
    /// per unit) before this call, so waiters are only woken here when the DAG is done or
    /// nothing is in flight any more and they must exit.
    pub fn mark_completed(&self, _unit_id: &str) {
        let mut state = self.state_lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        state.completed_count += 1;
        if state.completed_count >= state.total_count || state.in_flight == 0 {
            self.cvar.notify_all();
        }
    }

    /// Marks a unit as contested by an external process, deferring it for later retry.
    pub fn mark_contested(&self, unit_id: String) {
        let mut state = self.state_lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.failed_dependents.contains(&unit_id) {
            // Its dependency failed while it waited for the lock: it must not be compiled later.
            if state.skipped.insert(unit_id) {
                state.completed_count += 1;
            }
            self.cvar.notify_all();
            return;
        }
        state.contested.push_back(unit_id);
        if state.in_flight == 0 {
            self.cvar.notify_all();
        } else {
            self.cvar.notify_one();
        }
    }

    /// Records a fatal compilation error and wakes up all waiting threads to abort.
    pub fn mark_failed(&self, err: String) {
        let mut state = self.state_lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        state.has_failed = true;
        if state.fatal_error.is_none() {
            state.fatal_error = Some(err);
        }
        self.cvar.notify_all();
    }

    /// Whether a failed unit skips its dependents instead of stopping the build.
    pub fn keeps_going(&self) -> bool {
        self.state_lock().keep_going
    }

    /// Records a unit that failed without stopping the build. `dependents` are all units that depend
    /// on it, directly or through others: those not handed to a worker yet are skipped and counted as
    /// finished, so the queue still drains. A dependent that is already running finishes by itself.
    pub fn mark_failed_keep_going(&self, err: String, dependents: &[String]) {
        let mut state = self.state_lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        state.completed_count += 1;
        state.unit_errors.push(err);
        for id in dependents {
            state.failed_dependents.insert(id.clone());
            // Waiting in `contested` means it has not compiled: it is skipped like an unstarted unit.
            let waiting = state.contested.contains(id);
            if (waiting || !state.dispatched.contains(id)) && state.skipped.insert(id.clone()) {
                state.completed_count += 1;
            }
        }
        let QueueState {
            pending,
            contested,
            skipped,
            ..
        } = &mut *state;
        pending.skip(skipped);
        contested.retain(|id| !skipped.contains(id));
        if state.completed_count >= state.total_count || state.in_flight == 0 {
            self.cvar.notify_all();
        }
    }

    /// Takes the errors of the units that failed under `--keep-going`.
    pub fn take_unit_errors(&self) -> Vec<String> {
        std::mem::take(&mut self.state_lock().unit_errors)
    }

    /// The units skipped because a unit they depend on failed, sorted.
    pub fn skipped_units(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.state_lock().skipped.iter().cloned().collect();
        ids.sort();
        ids
    }

    /// Takes the fatal error message if any occurred.
    pub fn take_error(&self) -> Option<String> {
        let mut state = self.state_lock();
        state.fatal_error.take()
    }

    /// Returns `(completed_count, total_count)` to verify all DAG nodes completed.
    pub fn completed_and_total(&self) -> (usize, usize) {
        let state = self.state_lock();
        (state.completed_count, state.total_count)
    }
}

#[cfg(test)]
mod tests;

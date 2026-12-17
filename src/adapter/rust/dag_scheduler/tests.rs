// Mitts Build — Rust cache and compilation scheduling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

#[test]
fn test_fast_prng_shuffle_permutation() {
    let mut rng = FastPrng::new(42);
    let mut items = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    let original = items.clone();
    rng.shuffle(&mut items);
    assert_eq!(items.len(), original.len());
    let mut sorted = items.clone();
    sorted.sort();
    assert_eq!(sorted, original);
}

#[test]
fn test_wave_work_queue_empty() {
    let queue = WaveWorkQueue::new(vec![]);
    assert!(queue.pop_work().is_none());
    assert!(queue.take_error().is_none());
}

#[test]
fn test_wave_work_queue_single_item_flow() {
    let queue = WaveWorkQueue::new(vec!["unit_1".to_string()]);
    let (id, mode) = queue.pop_work().expect("expected item");
    assert_eq!(id, "unit_1");
    assert_eq!(mode, LockMode::TryLock);
    queue.mark_completed(&id);
    assert!(queue.pop_work().is_none());
}

#[test]
fn test_wave_work_queue_contested_deferral() {
    let queue = WaveWorkQueue {
        state: Mutex::new(QueueState {
            pending: vec!["u1".to_string(), "u2".to_string()].into(),
            contested: VecDeque::new(),
            in_flight: 0,
            completed_count: 0,
            total_count: 2,
            fatal_error: None,
            has_failed: false,
            dispatched: HashSet::new(),
            skipped: HashSet::new(),
            failed_dependents: HashSet::new(),
            unit_errors: Vec::new(),
            keep_going: false,
        }),
        cvar: Condvar::new(),
    };

    // Pop first: u1 in TryLock
    let (id1, mode1) = queue.pop_work().unwrap();
    assert_eq!(id1, "u1");
    assert_eq!(mode1, LockMode::TryLock);

    // Mark u1 contested
    queue.mark_contested(id1);

    // Second pop MUST be u2 in TryLock, NOT u1 blocking!
    let (id2, mode2) = queue.pop_work().unwrap();
    assert_eq!(id2, "u2");
    assert_eq!(mode2, LockMode::TryLock);

    // Mark u2 completed
    queue.mark_completed(&id2);

    // Now pending is empty, so u1 MUST pop in Blocking mode
    let (id3, mode3) = queue.pop_work().unwrap();
    assert_eq!(id3, "u1");
    assert_eq!(mode3, LockMode::Blocking);

    // Complete u1
    queue.mark_completed(&id3);

    // Queue is completely done
    assert!(queue.pop_work().is_none());
}

#[test]
fn test_wave_work_queue_multithreaded_concurrency() {
    let items: Vec<String> = (0..40).map(|i| format!("pkg_{}", i)).collect();
    let queue = Arc::new(WaveWorkQueue::new(items));
    let completed = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..4 {
        let q = Arc::clone(&queue);
        let c = Arc::clone(&completed);
        handles.push(thread::spawn(move || {
            let mut contested_once = false;
            while let Some((id, mode)) = q.pop_work() {
                // Artificially contest the first item this thread sees
                if !contested_once && mode == LockMode::TryLock {
                    contested_once = true;
                    q.mark_contested(id);
                    continue;
                }
                c.fetch_add(1, Ordering::SeqCst);
                q.mark_completed(&id);
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(completed.load(Ordering::SeqCst), 40);
    assert!(queue.pop_work().is_none());
    assert!(queue.take_error().is_none());
}

#[test]
fn test_wave_work_queue_fatal_error_abort() {
    let items: Vec<String> = (0..20).map(|i| format!("pkg_{}", i)).collect();
    let queue = Arc::new(WaveWorkQueue::new(items));

    let mut handles = Vec::new();
    for _ in 0..4 {
        let q = Arc::clone(&queue);
        handles.push(thread::spawn(move || {
            while let Some((id, _)) = q.pop_work() {
                if id == "pkg_5" {
                    q.mark_failed("synthetic rustc failure".to_string());
                    break;
                }
                q.mark_completed(&id);
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(
        queue.take_error(),
        Some("synthetic rustc failure".to_string())
    );
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn keep_going_counts_a_shared_dependent_once_and_drains() {
    // a and b fail, d depends on both, c is independent: 4 units in total.
    let queue = WaveWorkQueue::with_total(ids(&["a"]), 4).keep_going(true);
    let (a, _) = queue.pop_work().unwrap();
    queue.push_ready("b".to_string());
    queue.push_ready("c".to_string());
    queue.mark_failed_keep_going("a failed".to_string(), &ids(&["d"]));
    let (b, _) = queue.pop_work().unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("a", "b"));
    queue.mark_failed_keep_going("b failed".to_string(), &ids(&["d"]));
    queue.push_ready("d".to_string());
    let (c, _) = queue.pop_work().unwrap();
    assert_eq!(c, "c");
    queue.mark_completed(&c);
    assert!(queue.pop_work().is_none());
    assert_eq!(queue.completed_and_total(), (4, 4));
    assert_eq!(queue.skipped_units(), ids(&["d"]));
    assert_eq!(queue.take_unit_errors().len(), 2);
    assert!(queue.take_error().is_none());
}

#[test]
fn keep_going_skips_a_dependent_that_waits_for_a_contested_lock() {
    // d became ready early (pipelining), was contested, then its dependency u failed.
    let queue = WaveWorkQueue::with_total(ids(&["u"]), 3).keep_going(true);
    let (u, _) = queue.pop_work().unwrap();
    queue.push_ready("d".to_string());
    let (d, _) = queue.pop_work().unwrap();
    queue.mark_contested(d);
    queue.mark_failed_keep_going("u failed".to_string(), &ids(&["d", "e"]));
    assert_eq!(u, "u");
    assert!(queue.pop_work().is_none(), "d must not be compiled later");
    assert_eq!(queue.completed_and_total(), (3, 3));
    assert_eq!(queue.skipped_units(), ids(&["d", "e"]));
}

#[test]
fn keep_going_skips_a_dependent_contested_after_the_failure() {
    let queue = WaveWorkQueue::with_total(ids(&["u"]), 2).keep_going(true);
    let (_u, _) = queue.pop_work().unwrap();
    queue.push_ready("d".to_string());
    let (d, _) = queue.pop_work().unwrap();
    queue.mark_failed_keep_going("u failed".to_string(), &ids(&["d"]));
    queue.mark_contested(d);
    assert!(queue.pop_work().is_none());
    assert_eq!(queue.completed_and_total(), (2, 2));
}

#[test]
fn longer_paths_take_precedence_even_when_unblocked_later() {
    let mut ready = ReadyQueue::from(ids(&["short", "shorter"]));
    ready.set_priorities(HashMap::from([("long".into(), 3), ("short".into(), 1)]));
    ready.push("long".into());
    ready.push("skip".into());
    ready.skip(&HashSet::from(["skip".into()]));
    assert_eq!(ready.pop().as_deref(), Some("long"));
    assert_eq!(ready.pop().as_deref(), Some("short"));
    assert_eq!(ready.pop().as_deref(), Some("shorter"));
    assert!(ready.pop().is_none());
}

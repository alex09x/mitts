/*
 * Mitts Link — Bounded workers for independent input work
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cmp::Reverse;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const MAX_WORKERS: usize = 8;

pub(crate) fn parallel<T: Send>(
    count: usize,
    cost: impl Fn(usize) -> usize,
    work: impl Fn(usize) -> Option<T> + Sync,
) -> Option<Vec<T>> {
    let workers = thread::available_parallelism()
        .map_or(1, |parallelism| parallelism.get())
        .min(MAX_WORKERS)
        .min(count);
    if workers <= 1 {
        let mut results = Vec::new();
        results.try_reserve_exact(count).ok()?;
        for index in 0..count {
            results.push(work(index)?);
        }
        return Some(results);
    }
    // Start expensive inputs first, then let each worker claim more work
    // as it finishes. Return results in input order for the binding proof.
    let mut indices = Vec::new();
    indices.try_reserve_exact(count).ok()?;
    indices.extend((0..count).map(|index| (Reverse(cost(index)), index)));
    indices.sort_unstable();
    let next = AtomicUsize::new(0);
    let mut results = Vec::new();
    results.try_reserve_exact(count).ok()?;
    thread::scope(|scope| {
        let work = &work;
        let indices = &indices;
        let next = &next;
        let mut jobs = Vec::new();
        jobs.try_reserve_exact(workers).ok()?;
        for _ in 0..workers {
            let worker = thread::Builder::new().spawn_scoped(scope, move || {
                let mut done = Vec::new();
                while let Some(&(_, index)) = indices.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if done.try_reserve(1).is_err() {
                        next.fetch_max(count, Ordering::Relaxed);
                        return None;
                    }
                    let Some(result) = work(index) else {
                        next.fetch_max(count, Ordering::Relaxed);
                        return None;
                    };
                    done.push((index, result));
                }
                Some(done)
            });
            match worker {
                Ok(worker) => jobs.push(worker),
                Err(_) => {
                    next.fetch_max(count, Ordering::Relaxed);
                    return None;
                }
            }
        }
        for job in jobs {
            results.extend(job.join().ok()??);
        }
        Some(())
    })?;
    results.sort_unstable_by_key(|(index, _)| *index);
    let mut ordered = Vec::new();
    ordered.try_reserve_exact(count).ok()?;
    ordered.extend(results.into_iter().map(|(_, result)| result));
    Some(ordered)
}

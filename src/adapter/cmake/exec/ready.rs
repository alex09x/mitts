// Mitts Build — mix long and short compiles without idling workers.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::cmp::Reverse;
use std::collections::BinaryHeap;

// Priority, FIFO tie-breaker, edge index, large compilation.
type Item = (u64, Reverse<usize>, usize, bool);

pub(super) struct Ready {
    normal: BinaryHeap<Item>,
    large: BinaryHeap<Item>,
    limit: usize,
}

impl Ready {
    pub(super) fn new(jobs: usize) -> Self {
        Self {
            normal: BinaryHeap::new(),
            large: BinaryHeap::new(),
            limit: if jobs >= 8 { jobs.div_ceil(2) } else { jobs },
        }
    }

    pub(super) fn push(&mut self, item: Item) {
        if item.3 {
            self.large.push(item);
        } else {
            self.normal.push(item);
        }
    }

    // Each heap follows the critical path. Once half the workers are busy
    // with large sources, prefer a smaller job if one is ready. A blocked
    // pool is skipped by the caller just as in a single priority queue.
    pub(super) fn pop(&mut self, running_large: usize) -> Option<Item> {
        if self.normal.is_empty()
            || (running_large < self.limit && self.large.peek() > self.normal.peek())
        {
            self.large.pop()
        } else {
            self.normal.pop()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_sizes_only_when_there_is_an_alternative() {
        let mut ready = Ready::new(8);
        for i in 0..7 {
            ready.push((8, Reverse(i), i, true));
        }
        ready.push((2, Reverse(7), 7, false));
        ready.push((20, Reverse(8), 8, false));
        assert_eq!(ready.pop(0).unwrap().2, 8);
        for i in 0..4 {
            assert_eq!(ready.pop(i).unwrap().2, i);
        }
        let small = ready.pop(4).unwrap();
        assert_eq!(small.2, 7);
        // Even when the only light job's pool is full, we keep working.
        assert_eq!(ready.pop(4).unwrap().2, 4);
        ready.push(small);
        assert_eq!(ready.pop(5).unwrap().2, 7);
        assert_eq!(ready.pop(5).unwrap().2, 5);
        assert_eq!(ready.pop(6).unwrap().2, 6);
        assert!(ready.pop(7).is_none());
    }

    #[test]
    fn narrow_builds_keep_the_original_priority() {
        let mut ready = Ready::new(4);
        ready.push((8, Reverse(0), 0, true));
        ready.push((2, Reverse(1), 1, false));
        assert_eq!(ready.pop(3).unwrap().2, 0);
    }
}

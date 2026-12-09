/*
 * Mitts Link — Shared budgets for incremental proof verification
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::incremental::{names::MAX_SUFFIXES, MAX_SNAPSHOT_BYTES};

pub(in crate::incremental) struct VerificationBudget {
    bytes: AtomicU64,
    suffixes: AtomicUsize,
    repair_bytes: AtomicUsize,
}

impl Default for VerificationBudget {
    fn default() -> Self {
        Self {
            bytes: AtomicU64::new(MAX_SNAPSHOT_BYTES),
            suffixes: AtomicUsize::new(MAX_SUFFIXES),
            repair_bytes: AtomicUsize::new(32 * 1024 * 1024),
        }
    }
}

impl VerificationBudget {
    pub(in crate::incremental) fn reserve_repair(&self, bytes: usize) -> Option<()> {
        self.repair_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .ok()
            .map(|_| ())
    }

    pub(in crate::incremental) fn reserve(&self, bytes: u64, suffixes: usize) -> Option<()> {
        self.bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .ok()?;
        self.suffixes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(suffixes)
            })
            .ok()?;
        Some(())
    }
}

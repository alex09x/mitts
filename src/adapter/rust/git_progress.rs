/*
 * Mitts Build — progress reports from git dependency fetches
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Git dependency work (listing remote refs, fetching a repository into its mirror,
//! updating submodules) can take minutes. The git source reports each step here; a
//! command that wants to show it (`mitts update`, `mitts generate-lockfile`) installs a
//! sink, and without one the reports go nowhere.

use std::sync::{Arc, Mutex};

/// What git is doing for a dependency right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitStep {
    /// Listing the remote's refs or fetching the repository into the local mirror.
    Repository(String),
    /// Updating the submodules of a repository's checkout.
    Submodules(String),
}

/// A step started, or ended (successfully or not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitEvent {
    Started(GitStep),
    Finished(GitStep),
}

type Sink = Arc<dyn Fn(&GitEvent) + Send + Sync>;

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Installs `sink` until the returned guard is dropped.
pub fn install(sink: impl Fn(&GitEvent) + Send + Sync + 'static) -> SinkGuard {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(sink));
    SinkGuard(())
}

/// Removes the installed sink when dropped.
pub struct SinkGuard(());

impl Drop for SinkGuard {
    fn drop(&mut self) {
        *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn emit(event: &GitEvent) {
    let sink = SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(sink) = sink {
        sink(event);
    }
}

/// Reports `step` as started; it is reported finished when the guard drops.
pub fn begin(step: GitStep) -> StepGuard {
    emit(&GitEvent::Started(step.clone()));
    StepGuard(step)
}

pub struct StepGuard(GitStep);

impl Drop for StepGuard {
    fn drop(&mut self) {
        emit(&GitEvent::Finished(self.0.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_reported_started_then_finished_while_a_sink_is_installed() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        {
            let _sink = install(move |e| log.lock().unwrap().push(e.clone()));
            let _step = begin(GitStep::Repository("https://example.invalid/a".into()));
        }
        let _ignored = begin(GitStep::Submodules("https://example.invalid/b".into()));
        let seen = seen.lock().unwrap();
        assert_eq!(
            *seen,
            vec![
                GitEvent::Started(GitStep::Repository("https://example.invalid/a".into())),
                GitEvent::Finished(GitStep::Repository("https://example.invalid/a".into())),
            ]
        );
    }
}

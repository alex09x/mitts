/*
 * Mitts Build — status lines and a spinner while git dependencies are fetched
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! While dependencies are resolved, prints Cargo's `Updating git repository `URL`` line
//! once per repository (and `Updating git submodules of `URL`` before a submodule
//! update), and keeps a spinner naming the repository git is working on with a count of
//! finished git operations. The spinner follows Cargo's `term.progress.when` rules; the
//! status lines are printed on any stderr, as Cargo prints them.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use indicatif::{ProgressBar, ProgressStyle};

use crate::adapter::rust::git_progress::{self, GitEvent, GitStep, SinkGuard};

/// Shows git progress until dropped. `idle` is the spinner's message before any git work
/// (for example `Updating crates.io index`).
pub struct GitStatus {
    _sink: SinkGuard,
    bar: ProgressBar,
}

impl Drop for GitStatus {
    fn drop(&mut self) {
        self.bar.finish_and_clear();
    }
}

pub fn start(idle: &str) -> GitStatus {
    let bar = super::progress_when::new_bar(None);
    let style = ProgressStyle::default_spinner()
        .template("{spinner:.cyan.bold} {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    bar.set_style(style);
    bar.set_message(idle.to_string());
    bar.enable_steady_tick(Duration::from_millis(100));
    let shown = bar.clone();
    let seen = Mutex::new(HashSet::new());
    let finished = AtomicU64::new(0);
    let sink = git_progress::install(move |event| {
        let done = finished.load(Ordering::Relaxed);
        match event {
            GitEvent::Started(step) => {
                if let Some(line) = status_line(step, &mut seen.lock().unwrap()) {
                    shown.suspend(|| eprintln!("{line}"));
                }
                shown.set_message(spinner_message(step, done));
            }
            GitEvent::Finished(_) => {
                let done = finished.fetch_add(1, Ordering::Relaxed) + 1;
                shown.set_message(format!("{done} git operations finished"));
            }
        }
    });
    GitStatus { _sink: sink, bar }
}

/// The status line for a newly started step, or `None` when this repository was already
/// announced (listing its refs and then fetching it are one repository to the user).
fn status_line(step: &GitStep, seen: &mut HashSet<String>) -> Option<String> {
    match step {
        GitStep::Repository(url) => seen
            .insert(url.clone())
            .then(|| format!("{:>12} git repository `{url}`", "Updating")),
        GitStep::Submodules(url) => Some(format!(
            "{:>12} git submodules of `{url}`",
            "Updating"
        )),
    }
}

fn spinner_message(step: &GitStep, done: u64) -> String {
    let what = match step {
        GitStep::Repository(url) => format!("fetching {url}"),
        GitStep::Submodules(url) => format!("updating submodules of {url}"),
    };
    format!("[{done} finished] {what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_announced_once_and_submodules_each_time() {
        let mut seen = HashSet::new();
        let repo = GitStep::Repository("https://example.invalid/r".into());
        assert_eq!(
            status_line(&repo, &mut seen).as_deref(),
            Some("    Updating git repository `https://example.invalid/r`")
        );
        assert_eq!(status_line(&repo, &mut seen), None);
        let subs = GitStep::Submodules("https://example.invalid/r".into());
        assert!(status_line(&subs, &mut seen).is_some());
        assert!(status_line(&subs, &mut seen).is_some());
        assert_eq!(
            spinner_message(&subs, 2),
            "[2 finished] updating submodules of https://example.invalid/r"
        );
    }
}

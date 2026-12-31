/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A fix pass captures compiler JSON and hides intermediate errors. Its downloads
//! happen before the visible pass. Only the parent has a terminal to draw on.

use super::Ui;
use indicatif::ProgressBar;
use std::io::{self, BufRead, BufReader};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

static RELAY: AtomicBool = AtomicBool::new(false);
const MARK: &str = "\x1emitts-download ";

pub fn relay_to_parent() {
    RELAY.store(true, Ordering::Relaxed);
}

pub(crate) struct Download(Option<ProgressBar>);

impl Download {
    pub(crate) fn new(total: u64, prefix: &str) -> Self {
        if RELAY.load(Ordering::Relaxed) {
            eprintln!("{MARK}{total} {prefix}");
            Self(None)
        } else {
            Self(Some(Ui::create_progress_bar(total, prefix)))
        }
    }

    pub(crate) fn inc(&self, amount: u64) {
        match &self.0 {
            Some(bar) => bar.inc(amount),
            None => eprintln!("{MARK}+{amount}"),
        }
    }

    pub(crate) fn finish_and_clear(&self) {
        match &self.0 {
            Some(bar) => bar.finish_and_clear(),
            None => eprintln!("{MARK}done"),
        }
    }
}

/// Drain stderr while wait_with_output drains stdout. Never replay arbitrary
/// child output on the terminal. The final pass owns all diagnostics.
pub(crate) fn capture(mut cmd: Command) -> io::Result<Output> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = child.stderr.take().expect("piped stderr");
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut bar: Option<ProgressBar> = None;
            let mut input = BufReader::new(stderr);
            let mut line = Vec::new();
            while let Ok(1..) = input.read_until(b'\n', &mut line) {
                let event = std::str::from_utf8(&line)
                    .ok()
                    .and_then(|s| s.strip_prefix(MARK))
                    .map(str::trim_end);
                match event {
                    Some("done") => {
                        if let Some(pb) = bar.take() {
                            pb.finish_and_clear();
                        }
                    }
                    Some(tick) if tick.starts_with('+') => {
                        if let (Some(pb), Ok(amount)) = (&bar, tick[1..].parse()) {
                            pb.inc(amount);
                        }
                    }
                    Some(start) => {
                        if let Some((len, prefix @ ("📥 Cloning" | "📦 Fetching"))) =
                            start.split_once(' ')
                        {
                            if let Ok(total) = len.parse() {
                                bar = Some(Ui::create_progress_bar(total, prefix));
                            }
                        }
                    }
                    None => {}
                }
                line.clear();
            }
        });
        child.wait_with_output()
    })
}

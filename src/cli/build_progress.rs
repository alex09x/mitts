/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a command shows while it builds: the progress bar and, above it, everything the
//! compiler says. The build reports its failures here too, so a command that got a failed
//! build has nothing left to print.

use super::ui::Ui;
use crate::adapter::{BuildProgressCallback, BuildProgressEvent};
use anstream::{eprint, eprintln, println};
use indicatif::ProgressBar;
use std::sync::Arc;

/// Reports a build on `bar`, or as lines when there is none (`-v`). `start` is the bar's
/// first message (`Compiling...`), `tag` opens the line of each unit (`mitts::compile`).
pub fn callback(
    bar: Option<ProgressBar>,
    start: &'static str,
    tag: &'static str,
) -> BuildProgressCallback {
    BuildProgressCallback(Arc::new(move |event| match (event, &bar) {
        (BuildProgressEvent::InitTotal { total, cached }, Some(bar)) => {
            Ui::set_build_progress_total(bar, total, cached);
            bar.set_message(start);
        }
        (BuildProgressEvent::InitTotal { total, cached }, None) => {
            println!("[mitts::dag] Initialized DAG: {total} units ({cached} pre-cached)");
        }
        (BuildProgressEvent::Compiling(unit), Some(bar)) => bar.set_message(format!("• {unit}")),
        (BuildProgressEvent::Compiling(unit), None) => println!("[{tag}] • {unit}"),
        (BuildProgressEvent::Running(message), Some(bar)) => bar.set_message(message),
        (BuildProgressEvent::UnitFinished, Some(bar)) => {
            if bar.position() >= bar.length().unwrap_or(0) {
                bar.set_length(bar.position() + 1);
            }
            bar.inc(1);
            super::term_progress::set(bar.position(), bar.length());
        }
        (BuildProgressEvent::Running(_) | BuildProgressEvent::UnitFinished, None) => {}
        (BuildProgressEvent::UnitFailed, _) => super::term_progress::fail(),
        (BuildProgressEvent::CompilerMessage(text) | BuildProgressEvent::Diagnostic(text), bar) => {
            print_above(bar.as_ref(), &text)
        }
        (BuildProgressEvent::CompilerStdout(text), Some(bar)) => bar.suspend(|| to_stdout(&text)),
        (BuildProgressEvent::CompilerStdout(text), None) => to_stdout(&text),
    }))
}

/// Shows only what the compiler says (`--quiet`, and commands that draw no bar).
pub fn compiler_output_only() -> BuildProgressCallback {
    BuildProgressCallback(Arc::new(|event| match event {
        BuildProgressEvent::CompilerMessage(text) | BuildProgressEvent::Diagnostic(text) => {
            print_above(None, &text)
        }
        BuildProgressEvent::CompilerStdout(text) => to_stdout(&text),
        BuildProgressEvent::InitTotal { .. }
        | BuildProgressEvent::Compiling(_)
        | BuildProgressEvent::Running(_)
        | BuildProgressEvent::UnitFinished
        | BuildProgressEvent::UnitFailed => {}
    }))
}

/// Not through `anstream`: the text is the compiler's, for whatever reads it. Whole lines, as
/// Cargo passes it on: a JSON record may follow.
pub(super) fn to_stdout(text: &str) {
    if text.is_empty() || text.ends_with('\n') {
        std::print!("{text}");
    } else {
        std::println!("{text}");
    }
}

/// Prints to stderr, above the bar when one is drawn. A hidden bar (stderr is not a
/// terminal, `CI` is set) drops what is printed through it: warnings never reached CI logs.
pub(super) fn print_above(bar: Option<&ProgressBar>, text: &str) {
    let text = super::highlight::for_stderr(text);
    match bar {
        Some(bar) if !bar.is_hidden() => bar.println(text),
        _ if text.ends_with('\n') => eprint!("{text}"),
        _ => eprintln!("{text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_is_taken_with_and_without_a_bar() {
        for bar in [None, Some(Ui::create_build_progress("dev"))] {
            for callback in [
                callback(bar.clone(), "Compiling...", "mitts::compile"),
                compiler_output_only(),
            ] {
                for event in [
                    BuildProgressEvent::InitTotal {
                        total: 3,
                        cached: 1,
                    },
                    BuildProgressEvent::Compiling("demo".to_string()),
                    BuildProgressEvent::Running("• demo 3s".to_string()),
                    BuildProgressEvent::UnitFinished,
                    BuildProgressEvent::UnitFailed,
                    BuildProgressEvent::CompilerMessage("warning: unused\n".to_string()),
                    BuildProgressEvent::Diagnostic("a note".to_string()),
                    BuildProgressEvent::CompilerStdout(String::new()),
                ] {
                    callback.0(event);
                }
            }
            if let Some(bar) = bar {
                assert_eq!(bar.position(), 2, "one unit was cached and one finished");
                bar.finish_and_clear();
            }
        }
    }
}

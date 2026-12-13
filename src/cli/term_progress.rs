/*
 * Mitts Build — build progress reported to the terminal emulator (OSC 9;4), as Cargo does
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Terminals such as Windows Terminal, ConEmu, Ghostty, WezTerm, Konsole and Ptyxis show a
//! program's progress on the tab or the task bar when it writes `ESC ] 9 ; 4 ; state ;
//! percent ST` to the terminal. Cargo does this while it draws its progress bar; Mitts follows
//! the same rules:
//!
//! - only while a progress bar is drawn (`term.progress.when`, stderr a terminal);
//! - `term.progress.term-integration` (config or `CARGO_TERM_PROGRESS_TERM_INTEGRATION`)
//!   turns it on or off; unset, the terminal is detected as Cargo detects it
//!   (`anstyle-progress`, the crate Cargo uses);
//! - indeterminate while planning, then the percentage of finished units, red after a failed
//!   unit, and removed when the bar goes away (also on Ctrl-C).
//!
//! A sequence is written only when the shown state changes, in one write under the stderr
//! lock, so it never splits a progress bar frame.

use anstyle_progress::TermProgress;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Nothing shown yet.
const NOTHING: u8 = u8::MAX;
/// Indeterminate (no percentage).
const INDETERMINATE: u8 = u8::MAX - 1;

/// Whether this process reports progress; set by [`start`], cleared by [`clear`].
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// A unit failed: the rest of the run is shown in the error state.
static FAILED: AtomicBool = AtomicBool::new(false);
/// The last state written: a percentage, [`INDETERMINATE`] or [`NOTHING`].
static LAST: AtomicU8 = AtomicU8::new(NOTHING);

/// The sequence that removes the progress (`ESC ] 9 ; 4 ; 0 ; ST`).
#[cfg(unix)]
const REMOVE: &[u8] = b"\x1b]9;4;0;\x1b\\";

/// Whether to report, by `term.progress.term-integration` or else terminal detection.
/// `bar_drawn` is whether a progress bar is drawn at all.
pub fn enabled(bar_drawn: bool) -> bool {
    if !bar_drawn || !std::io::stderr().is_terminal() {
        return false;
    }
    let configured = std::env::current_dir().ok().and_then(|cwd| {
        crate::adapter::rust::cargo_config_value::get(&cwd, "term.progress.term-integration")
            .ok()
            .flatten()
            .and_then(|value| value.as_bool().ok())
    });
    configured.unwrap_or_else(|| anstyle_progress::supports_term_progress(true))
}

/// Starts reporting (indeterminate) when [`enabled`] says so.
pub fn start(bar_drawn: bool) {
    if enabled(bar_drawn) {
        FAILED.store(false, Ordering::SeqCst);
        LAST.store(NOTHING, Ordering::SeqCst);
        ACTIVE.store(true, Ordering::SeqCst);
        show(INDETERMINATE);
    }
}

/// Reports `done` of `total` units; an unknown total stays indeterminate.
pub fn set(done: u64, total: Option<u64>) {
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    show(percent(done, total));
}

/// Shows the rest of the run in the error state, as Cargo does after a failed unit.
pub fn fail() {
    if ACTIVE.load(Ordering::SeqCst) && !FAILED.swap(true, Ordering::SeqCst) {
        let last = LAST.swap(NOTHING, Ordering::SeqCst);
        show(if last == NOTHING { INDETERMINATE } else { last });
    }
}

/// Removes the progress from the terminal; a no-op when nothing was reported.
pub fn clear() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        write(&TermProgress::remove().to_string());
    }
}

/// [`clear`] from a signal handler: no allocation and no lock, one `write(2)`.
#[cfg(unix)]
pub(super) fn clear_from_signal() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        unsafe {
            let _ = libc::write(
                libc::STDERR_FILENO,
                REMOVE.as_ptr() as *const _,
                REMOVE.len(),
            );
        }
    }
}

fn percent(done: u64, total: Option<u64>) -> u8 {
    match total {
        Some(total) if total > 0 => (done.min(total) * 100 / total) as u8,
        _ => INDETERMINATE,
    }
}

fn show(state: u8) {
    if LAST.swap(state, Ordering::SeqCst) == state {
        return;
    }
    write(&encode(state, FAILED.load(Ordering::SeqCst)).to_string());
}

/// The sequence for `state`, in the error state after a failure (Cargo shows an error with
/// no percentage as 100 %).
fn encode(state: u8, failed: bool) -> TermProgress {
    match (state, failed) {
        (INDETERMINATE, false) => TermProgress::start(),
        (INDETERMINATE, true) => TermProgress::error().percent(100),
        (pct, false) => TermProgress::start().percent(pct),
        (pct, true) => TermProgress::error().percent(pct),
    }
}

fn write(sequence: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(sequence.as_bytes());
    let _ = err.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_match_cargo() {
        assert_eq!(
            encode(INDETERMINATE, false).to_string(),
            "\x1b]9;4;3;\x1b\\"
        );
        assert_eq!(encode(42, false).to_string(), "\x1b]9;4;1;42\x1b\\");
        assert_eq!(encode(42, true).to_string(), "\x1b]9;4;2;42\x1b\\");
        assert_eq!(
            encode(INDETERMINATE, true).to_string(),
            "\x1b]9;4;2;100\x1b\\"
        );
        assert_eq!(TermProgress::remove().to_string(), "\x1b]9;4;0;\x1b\\");
        #[cfg(unix)]
        assert_eq!(REMOVE, TermProgress::remove().to_string().as_bytes());
    }

    #[test]
    fn percent_of_finished_units() {
        assert_eq!(percent(0, Some(200)), 0);
        assert_eq!(percent(1, Some(3)), 33);
        assert_eq!(percent(200, Some(200)), 100);
        assert_eq!(percent(5, Some(4)), 100);
        assert_eq!(percent(3, Some(0)), INDETERMINATE);
        assert_eq!(percent(3, None), INDETERMINATE);
    }

    #[test]
    fn nothing_without_a_progress_bar() {
        assert!(!enabled(false));
    }
}
